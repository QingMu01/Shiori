//! `assets.import.plan` / `assets.import.commit`, import drafts and the
//! asynchronous `import_commit` job runner.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shiori_api::{
    ActorKind, ActorRef, ApiError, AssetClass, BatchStatus, ErrorCode, FieldSource,
    FieldSourceKind, FileRefView, FileRole, FileSpec, FrameMapView, FrameStructureMode,
    FrameStructureSpec, FrameStructureSummary, IDEMPOTENCY_RETENTION_SECONDS,
    ImportCommitItemResult, ImportCommitJobResult, ImportCommitParams, ImportCommitResult,
    ImportDraftItem, ImportPlanItemResult, ImportPlanResult, ImportPreviewOptions, ImportWarning,
    JobKind, JobOwnerKind, JobResult, JobStatus, MAX_BATCH_ITEMS, MAX_PREVIEW_COLUMNS,
    MIN_PREVIEW_COLUMNS, MetadataFields, Placement, PreviewBackground, SequenceView,
    TechnicalFacts,
};

use crate::assets;
use crate::blob;
use crate::db;
use crate::dispatch::AuthContext;
use crate::fault;
use crate::frames;
use crate::import_roots;
use crate::jobs::{self, ClaimedJob, JobItemInput, JobRunner, NewJob};
use crate::media;
use crate::metadata::TagNormalizer;
use crate::params;
use crate::placement;
use crate::preview::{self, DraftKey, PreviewFileInfo, PreviewFilePixels, PreviewInput};
use crate::processor;
use crate::state::CoreState;
use crate::store;
use crate::time::{format_epoch, now_epoch, now_rfc3339};
use crate::upload;

pub const DRAFT_RETENTION_SECONDS: i64 = 3600;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DraftExtraFileRecord {
    pub role: FileRole,
    #[serde(default)]
    pub ordinal: u32,
    pub source: String,
    pub name: String,
    pub sha256: String,
    pub size_bytes: u64,
    #[serde(default = "default_png_mime")]
    pub mime: String,
    pub technical_facts: TechnicalFacts,
}

fn default_png_mime() -> String {
    "image/png".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DraftItemRecord {
    pub index: u32,
    pub source: String,
    pub file_name: String,
    pub asset_class: AssetClass,
    pub source_sha256: String,
    pub size_bytes: u64,
    #[serde(default = "default_png_mime")]
    pub mime: String,
    pub technical_facts: TechnicalFacts,
    #[serde(default)]
    pub extra_files: Vec<DraftExtraFileRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<crate::content::ParsedContent>,
    #[serde(default)]
    pub content_deferred: bool,
    pub frame_map: FrameMapView,
    pub sequences: Vec<SequenceView>,
    pub default_sequence: Option<String>,
    pub frame_structure_summary: FrameStructureSummary,
    pub metadata: MetadataFields,
    #[serde(default = "default_placement")]
    pub placement: Placement,
}

fn default_placement() -> Placement {
    Placement::default()
}

#[derive(Debug, Clone)]
pub(crate) struct ValidatedFileSpec {
    pub role: FileRole,
    pub ordinal: u32,
    pub source: String,
    pub name: String,
}

/// Validates the request-level shape of additional `files[]` entries. Path
/// resolution, existence and decoding are validated per item/file later.
pub(crate) fn validate_file_specs(
    files: Option<&[FileSpec]>,
) -> Result<Vec<ValidatedFileSpec>, ApiError> {
    let Some(files) = files else {
        return Ok(Vec::new());
    };
    let mut next_ordinal: std::collections::HashMap<FileRole, u32> =
        std::collections::HashMap::new();
    let mut validated = Vec::with_capacity(files.len());
    for (file_index, file) in files.iter().enumerate() {
        let ordinal = *next_ordinal.get(&file.role).unwrap_or(&0);
        if file.role == FileRole::Primary {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "additional files must not use the primary role",
            )
            .with_detail("field", "files")
            .with_detail("reason", "invalid_file_role")
            .with_detail("file_index", file_index as u64)
            .with_detail("role", role_as_str(file.role))
            .with_detail("file_ordinal", ordinal));
        }
        let name = match &file.name {
            Some(name) if !name.trim().is_empty() => name.clone(),
            Some(_) => {
                return Err(ApiError::new(
                    ErrorCode::InvalidRequest,
                    "file name must not be empty",
                )
                .with_detail("field", "name")
                .with_detail("reason", "invalid_value")
                .with_detail("file_index", file_index as u64)
                .with_detail("file_ordinal", ordinal));
            }
            None => basename_or_default(&file.source),
        };
        next_ordinal.insert(file.role, ordinal.saturating_add(1));
        validated.push(ValidatedFileSpec {
            role: file.role,
            ordinal,
            source: file.source.clone(),
            name,
        });
    }
    Ok(validated)
}

pub(crate) fn role_as_str(role: FileRole) -> &'static str {
    match role {
        FileRole::Primary => "primary",
        FileRole::Attachment => "attachment",
        FileRole::AtlasMetadata => "atlas_metadata",
        FileRole::Texture => "texture",
        FileRole::Skeleton => "skeleton",
        FileRole::Other => "other",
        FileRole::Manifest => "manifest",
        FileRole::Subtitle => "subtitle",
        FileRole::Model => "model",
        FileRole::Material => "material",
        FileRole::Animation => "animation",
        FileRole::Motion => "motion",
        FileRole::Expression => "expression",
    }
}

pub(crate) fn basename_or_default(source: &str) -> String {
    source
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("image.png")
        .to_string()
}

pub(crate) fn with_file_context(
    mut error: ApiError,
    source: &str,
    role: FileRole,
    ordinal: u32,
) -> ApiError {
    if !error.details.contains_key("source") {
        error
            .details
            .insert("source".to_string(), Value::String(source.to_string()));
    }
    if !error.details.contains_key("file_role") {
        error.details.insert(
            "file_role".to_string(),
            Value::String(role_as_str(role).to_string()),
        );
    }
    if !error.details.contains_key("file_ordinal") {
        error
            .details
            .insert("file_ordinal".to_string(), Value::from(ordinal));
    }
    error
}

struct DraftFileData {
    role: FileRole,
    ordinal: u32,
    source: String,
    name: String,
    decoded: media::DecodedSource,
    technical_facts: TechnicalFacts,
}

fn draft_file_pixels(files: &[DraftFileData]) -> Vec<PreviewFilePixels> {
    files
        .iter()
        .map(|file| PreviewFilePixels {
            info: PreviewFileInfo {
                role: file.role,
                ordinal: file.ordinal,
                blob_sha256: file.decoded.sha256.clone(),
                width: file.decoded.pixels.width,
                height: file.decoded.pixels.height,
            },
            pixels: file.decoded.pixels.clone(),
        })
        .collect()
}

fn draft_file_refs(files: &[DraftFileData]) -> Vec<FileRefView> {
    files
        .iter()
        .map(|file| FileRefView {
            role: file.role,
            ordinal: file.ordinal,
            name: file.name.clone(),
            mime: "image/png".to_string(),
            blob_sha256: file.decoded.sha256.clone(),
            size_bytes: file.decoded.size_bytes,
            relative_path: None,
            technical_facts: Some(file.technical_facts.clone()),
        })
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DraftPrecheckFailureRecord {
    pub index: u32,
    pub source: String,
    pub error: ApiError,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DraftPlan {
    pub items: Vec<DraftItemRecord>,
    #[serde(default)]
    pub precheck_failures: Vec<DraftPrecheckFailureRecord>,
}

pub(crate) fn find_draft_item_in_plan(
    plan_json: &str,
    item_index: u32,
) -> Result<DraftItemRecord, ApiError> {
    let plan: DraftPlan = serde_json::from_str(plan_json)
        .map_err(|error| db::internal_error("draft plan decode", error))?;
    plan.items
        .into_iter()
        .find(|item| item.index == item_index)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawImportPlanParams {
    #[serde(default)]
    root_id: Option<String>,
    #[serde(default)]
    upload_id: Option<String>,
    manifest: RawManifest,
    #[serde(default)]
    preview_options: Option<ImportPreviewOptions>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifest {
    items: Vec<RawManifestItem>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawManifestItem {
    source: String,
    #[serde(default)]
    files: Option<Vec<FileSpec>>,
    #[serde(default)]
    metadata: Option<Value>,
    #[serde(default)]
    placement: Option<Value>,
    #[serde(default)]
    frame_structure: Option<FrameStructureSpec>,
}

/// Resolved controlled source root for import planning, replacement and
/// frame-structure detection.
#[derive(Debug, Clone)]
pub(crate) struct SourceContext {
    root_path: String,
    upload: Option<upload::ResolvedUpload>,
}

impl SourceContext {
    pub fn root(_root_id: String, root_path: String) -> Self {
        Self {
            root_path,
            upload: None,
        }
    }

    pub fn upload(resolved: upload::ResolvedUpload) -> Self {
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
            upload::validate_source_relative_path(source)?;
            if !upload.files.iter().any(|file| file.path == source) {
                return Err(not_found());
            }
            upload::resolve_upload_source_path(&upload.base_dir, source)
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
        match media::file_sha256(path) {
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

fn not_found() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "resource not found")
}

fn draft_expired_error() -> ApiError {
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
    match blob::resolve_import_source(root_path, source, state.library.root(), &state.runtime_dir) {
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

fn parse_import_metadata(raw: Option<&Value>) -> Result<MetadataFields, ApiError> {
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

#[derive(Debug, Clone)]
struct DraftOwnerInfo {
    owner_kind: String,
    owner_session_id: Option<String>,
    principal_kind: String,
    principal_id: String,
    adapter: Option<String>,
}

impl DraftOwnerInfo {
    fn from_auth(auth: &AuthContext) -> Self {
        let actor = auth.actor_ref();
        let actor_kind = match actor.kind {
            ActorKind::Ai => "ai",
            ActorKind::Human => "human",
            ActorKind::Admin | ActorKind::System => "human",
        };
        let adapter = auth.session().map(|row| row.adapter.clone());
        match auth {
            AuthContext::Admin => Self {
                owner_kind: "admin".to_string(),
                owner_session_id: None,
                principal_kind: "human".to_string(),
                principal_id: actor
                    .principal_id
                    .unwrap_or_else(|| "local-admin".to_string()),
                adapter: Some("admin".to_string()),
            },
            AuthContext::Session(row) => Self {
                owner_kind: "session".to_string(),
                owner_session_id: Some(row.session_id.clone()),
                principal_kind: actor_kind.to_string(),
                principal_id: actor
                    .principal_id
                    .unwrap_or_else(|| row.principal.id.clone()),
                adapter,
            },
        }
    }

    fn actor_ref(&self) -> ActorRef {
        ActorRef {
            kind: match self.principal_kind.as_str() {
                "ai" => ActorKind::Ai,
                _ => ActorKind::Human,
            },
            principal_id: Some(self.principal_id.clone()),
            session_id: self.owner_session_id.clone(),
        }
    }

    fn field_source(&self, written_at: &str) -> FieldSource {
        FieldSource {
            kind: FieldSourceKind::Import,
            principal_id: Some(self.principal_id.clone()),
            session_id: self.owner_session_id.clone(),
            adapter: self.adapter.clone(),
            written_at: written_at.to_string(),
            based_on_version_id: None,
            review_status: Some(shiori_api::ReviewStatus::Accepted),
            reviewed_at: None,
            reviewer_id: None,
            policy: None,
            promotion_batch: None,
        }
    }
}

fn draft_visible_to(auth: &AuthContext, owner_kind: &str, owner_session_id: Option<&str>) -> bool {
    if auth.is_admin() {
        owner_kind == "admin"
    } else if let Some(session) = auth.session() {
        owner_kind == "session" && owner_session_id == Some(session.session_id.as_str())
    } else {
        false
    }
}

struct PendingDraftPreview {
    preview_id: String,
    item_index: u32,
    manifest_json: String,
    relative_path: String,
    content_sha256: String,
}

struct PlanItemOutcome {
    result: ImportPlanItemResult,
    record: Option<DraftItemRecord>,
    previews: Vec<PendingDraftPreview>,
}

#[derive(Debug, Clone, Copy)]
struct DraftPreviewOptions {
    background: PreviewBackground,
    columns: Option<u32>,
    render_previews: bool,
}

struct DraftPreviewBuild {
    previews: Vec<(shiori_api::PreviewManifest, PendingDraftPreview)>,
    warnings: Vec<ImportWarning>,
}

fn is_preview_budget_error(error: &ApiError) -> bool {
    error.code == ErrorCode::InvalidRequest
        && error.details.get("reason").and_then(Value::as_str) == Some("pixel_limit_exceeded")
}

fn skipped_preview_warning(kind: shiori_api::PreviewKind, error: &ApiError) -> ImportWarning {
    let mut warning = ImportWarning::new(
        "draft_preview_skipped",
        "draft preview skipped because its canvas exceeds the preview budget",
    );
    warning
        .details
        .insert("kind".to_string(), json!(processor::kind_as_str(kind)));
    if let Some(max_dimension) = error.details.get("max_dimension") {
        warning
            .details
            .insert("max_dimension".to_string(), max_dimension.clone());
    }
    if let Some(max_pixels) = error.details.get("max_pixels") {
        warning
            .details
            .insert("max_pixels".to_string(), max_pixels.clone());
    }
    warning
}

fn fitting_preview_columns(
    processor: &Arc<dyn processor::FramePreviewProcessor>,
    kind: shiori_api::PreviewKind,
    selection: &preview::PreviewSelection,
    requested: u32,
) -> Option<u32> {
    let mut candidates = vec![requested];
    for columns in 1..=16 {
        if columns != requested {
            candidates.push(columns);
        }
    }
    candidates.into_iter().find(|&columns| {
        processor
            .layout(&preview::layout_request_for(
                kind,
                PreviewBackground::Checkerboard,
                columns,
                &selection.frames,
            ))
            .is_ok()
    })
}

fn build_draft_previews(
    state: &CoreState,
    draft_id: &str,
    item_index: u32,
    record: &DraftItemRecord,
    files: &[PreviewFilePixels],
    options: &DraftPreviewOptions,
) -> Result<DraftPreviewBuild, ApiError> {
    if !options.render_previews {
        return Ok(DraftPreviewBuild {
            previews: Vec::new(),
            warnings: Vec::new(),
        });
    }
    let mut written = Vec::new();
    let outcome = (|| -> Result<DraftPreviewBuild, ApiError> {
        let asset_id = format!("draft:{draft_id}:{item_index}");
        let mut selections = Vec::new();
        match record.frame_map.mode {
            FrameStructureMode::Single => {
                let selection = preview::select_frames(
                    &record.frame_map,
                    &record.sequences,
                    record.default_sequence.as_deref(),
                    shiori_api::PreviewKind::Frame,
                    None,
                    None,
                    None,
                )?;
                selections.push((shiori_api::PreviewKind::Frame, selection));
            }
            _ => {
                let overlay = preview::select_frames(
                    &record.frame_map,
                    &record.sequences,
                    record.default_sequence.as_deref(),
                    shiori_api::PreviewKind::SlotOverlay,
                    None,
                    None,
                    options.columns,
                )?;
                selections.push((shiori_api::PreviewKind::SlotOverlay, overlay));
                if !record.sequences.is_empty() {
                    let filmstrip = preview::select_frames(
                        &record.frame_map,
                        &record.sequences,
                        record.default_sequence.as_deref(),
                        shiori_api::PreviewKind::Filmstrip,
                        None,
                        None,
                        None,
                    )?;
                    selections.push((shiori_api::PreviewKind::Filmstrip, filmstrip));
                }
            }
        }
        let mut previews = Vec::with_capacity(selections.len());
        let mut warnings = Vec::new();
        for (kind, mut selection) in selections {
            let processor = processor::selected_processor(kind)?;
            if matches!(
                kind,
                shiori_api::PreviewKind::SlotOverlay | shiori_api::PreviewKind::ContactSheet
            ) {
                let requested = selection.columns;
                match fitting_preview_columns(&processor, kind, &selection, requested) {
                    Some(columns) => selection.columns = columns,
                    None => {
                        let (max_dimension, max_pixels) =
                            processor::preview_output_limits(selection.frames.len());
                        warnings.push(skipped_preview_warning(
                            kind,
                            &ApiError::new(
                                ErrorCode::InvalidRequest,
                                "preview dimensions exceed the maximum output size",
                            )
                            .with_detail("reason", "pixel_limit_exceeded")
                            .with_detail("max_dimension", max_dimension)
                            .with_detail("max_pixels", max_pixels),
                        ));
                        continue;
                    }
                }
            }
            let input = PreviewInput {
                asset_id: asset_id.clone(),
                version_id: "draft".to_string(),
                kind,
                background: options.background,
                sequence: selection.sequence,
                manifest_sequence: selection.manifest_sequence,
                frames: selection.frames,
                columns: selection.columns,
                processor,
                draft: Some(DraftKey {
                    draft_id: draft_id.to_string(),
                    item_index,
                }),
                files,
            };
            let plan = match preview::plan_preview(&input) {
                Ok(plan) => plan,
                Err(error) if is_preview_budget_error(&error) => {
                    warnings.push(skipped_preview_warning(kind, &error));
                    continue;
                }
                Err(error) => return Err(error),
            };
            let png_bytes = match preview::render_plan_png(&plan, files) {
                Ok(bytes) => bytes,
                Err(error) if is_preview_budget_error(&error) => {
                    warnings.push(skipped_preview_warning(kind, &error));
                    continue;
                }
                Err(error) => return Err(error),
            };
            preview::write_preview_cache(
                state.library.root(),
                &plan.manifest.preview_id,
                &png_bytes,
            )?;
            written.push(plan.manifest.preview_id.clone());
            let manifest_json = serde_json::to_string(&plan.manifest)
                .map_err(|error| db::internal_error("draft manifest encode", error))?;
            let content_sha256 = crate::auth::sha256_hex(&png_bytes);
            let pending = PendingDraftPreview {
                preview_id: plan.manifest.preview_id.clone(),
                item_index,
                manifest_json,
                relative_path: preview::preview_relative_path(&plan.manifest.preview_id),
                content_sha256,
            };
            previews.push((plan.manifest, pending));
        }
        Ok(DraftPreviewBuild { previews, warnings })
    })();
    if outcome.is_err() {
        remove_preview_files(state.library.root(), &written);
    }
    outcome
}

#[allow(clippy::too_many_arguments)]
fn process_plan_item(
    state: &CoreState,
    auth: &AuthContext,
    draft_id: &str,
    index: u32,
    context: &SourceContext,
    item: &RawManifestItem,
    tag_normalizer: &TagNormalizer,
    preview_options: &DraftPreviewOptions,
) -> Result<PlanItemOutcome, ApiError> {
    let fail = |error: ApiError| PlanItemOutcome {
        result: ImportPlanItemResult {
            index,
            source: item.source.clone(),
            ok: false,
            error: Some(error),
            warnings: Vec::new(),
            draft: None,
        },
        record: None,
        previews: Vec::new(),
    };
    let placement = match &item.placement {
        None => context.default_placement(),
        Some(raw) => match placement::parse_placement_value(raw) {
            Ok(placement) => placement,
            Err(error) => return Ok(fail(error)),
        },
    };
    {
        let conn = state.db.lock();
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        if scope.is_restricted() && !scope.can_access_placement(&placement.path) {
            return Ok(fail(
                ApiError::new(
                    ErrorCode::OutOfScope,
                    "placement is outside the allowed read scope",
                )
                .with_detail("field", "placement.path")
                .with_detail("reason", "placement_out_of_scope"),
            ));
        }
    }
    if let Some(target) = context.upload_target_placement()
        && !placement::placement_within_target(&placement.path, &target.path)
    {
        return Ok(fail(
            ApiError::new(
                ErrorCode::OutOfScope,
                "placement is outside the upload target placement",
            )
            .with_detail("field", "placement.path")
            .with_detail("reason", "placement_outside_target"),
        ));
    }
    if !placement::is_root(&placement.path) {
        let conflict = {
            let conn = state.db.lock();
            placement::find_active_placement_owner(&conn, &placement.path, None)?
        };
        if let Some(owner) = conflict {
            return Ok(fail(placement::placement_conflict_error(
                &owner,
                &placement.path,
            )));
        }
    }
    let validated_files = match validate_file_specs(item.files.as_deref()) {
        Ok(files) => files,
        Err(error) => return Ok(fail(error)),
    };
    let source_path = match context.resolve(state, &item.source) {
        Ok(path) => path,
        Err(error) => return Ok(fail(error)),
    };
    if let Err(error) =
        context.verify_existing_file(&source_path, &item.source, FileRole::Primary, 0)
    {
        return Ok(fail(error));
    }
    let file_name = basename_or_default(&item.source);
    let (primary_bytes, primary_sha, primary_size) = match media::read_source_bytes(&source_path) {
        Ok(value) => value,
        Err(error) => return Ok(fail(error)),
    };
    let primary_mime = crate::content::mime_for_path_and_bytes(&item.source, &primary_bytes);
    if primary_mime != "image/png" {
        return Ok(process_non_png_plan_item(
            state,
            draft_id,
            index,
            item,
            context,
            &validated_files,
            tag_normalizer,
            preview_options,
            file_name,
            primary_mime,
            primary_bytes,
            primary_sha,
            primary_size,
            placement,
        ));
    }
    let pixels = match media::decode_png_bytes_cached(&primary_sha, &primary_bytes) {
        Ok(pixels) => pixels,
        Err(error) => return Ok(fail(error)),
    };
    let decoded = media::DecodedSource {
        sha256: primary_sha,
        size_bytes: primary_size,
        pixels,
    };
    if let Err(error) = context.check_upload_content(
        &item.source,
        &decoded.sha256,
        decoded.size_bytes,
        FileRole::Primary,
        0,
    ) {
        return Ok(fail(error));
    }
    let primary_facts = decoded.technical_facts();
    let mut files = Vec::with_capacity(1 + validated_files.len());
    files.push(DraftFileData {
        role: FileRole::Primary,
        ordinal: 0,
        source: item.source.clone(),
        name: file_name.clone(),
        decoded,
        technical_facts: primary_facts.clone(),
    });
    for spec in validated_files {
        let file_path = match context.resolve(state, &spec.source) {
            Ok(path) => path,
            Err(error) => {
                return Ok(fail(with_file_context(
                    error,
                    &spec.source,
                    spec.role,
                    spec.ordinal,
                )));
            }
        };
        if let Err(error) =
            context.verify_existing_file(&file_path, &spec.source, spec.role, spec.ordinal)
        {
            return Ok(fail(with_file_context(
                error,
                &spec.source,
                spec.role,
                spec.ordinal,
            )));
        }
        let decoded = match media::read_and_decode_source(&file_path) {
            Ok(decoded) => decoded,
            Err(error) => {
                return Ok(fail(with_file_context(
                    error,
                    &spec.source,
                    spec.role,
                    spec.ordinal,
                )));
            }
        };
        if let Err(error) = context.check_upload_content(
            &spec.source,
            &decoded.sha256,
            decoded.size_bytes,
            spec.role,
            spec.ordinal,
        ) {
            return Ok(fail(error));
        }
        let facts = decoded.technical_facts();
        files.push(DraftFileData {
            role: spec.role,
            ordinal: spec.ordinal,
            source: spec.source,
            name: spec.name,
            decoded,
            technical_facts: facts,
        });
    }
    let frame_spec = item.frame_structure.clone().unwrap_or(FrameStructureSpec {
        mode: FrameStructureMode::Single,
        grid: None,
        empty_keys: None,
        frames: None,
        sequences: None,
    });
    let file_infos: Vec<frames::SourceFileInfo> = files
        .iter()
        .map(|file| frames::SourceFileInfo {
            role: file.role,
            ordinal: file.ordinal,
            width: file.decoded.pixels.width,
            height: file.decoded.pixels.height,
        })
        .collect();
    let normalized = match frames::normalize_frame_structure_with_files(&frame_spec, &file_infos) {
        Ok(normalized) => normalized,
        Err(error) => return Ok(fail(error)),
    };
    let metadata = match parse_import_metadata(item.metadata.as_ref()) {
        Ok(mut metadata) => {
            metadata.tags = tag_normalizer.normalize_all(&metadata.tags);
            metadata
        }
        Err(error) => return Ok(fail(error)),
    };
    let preview_files = draft_file_pixels(&files);
    let file_refs = draft_file_refs(&files);
    let extra_files: Vec<DraftExtraFileRecord> = files
        .iter()
        .skip(1)
        .map(|file| DraftExtraFileRecord {
            role: file.role,
            ordinal: file.ordinal,
            source: file.source.clone(),
            name: file.name.clone(),
            sha256: file.decoded.sha256.clone(),
            size_bytes: file.decoded.size_bytes,
            mime: "image/png".to_string(),
            technical_facts: file.technical_facts.clone(),
        })
        .collect();
    let record = DraftItemRecord {
        index,
        source: item.source.clone(),
        file_name,
        asset_class: normalized.asset_class,
        source_sha256: files[0].decoded.sha256.clone(),
        size_bytes: files[0].decoded.size_bytes,
        mime: "image/png".to_string(),
        technical_facts: primary_facts.clone(),
        extra_files,
        content: None,
        content_deferred: false,
        frame_map: normalized.frame_map.clone(),
        sequences: normalized.sequences.clone(),
        default_sequence: normalized.default_sequence.clone(),
        frame_structure_summary: normalized.summary.clone(),
        metadata: metadata.clone(),
        placement: placement.clone(),
    };
    let built_previews = match build_draft_previews(
        state,
        draft_id,
        index,
        &record,
        &preview_files,
        preview_options,
    ) {
        Ok(built) => built,
        Err(error) => return Ok(fail(error)),
    };
    let mut manifests = Vec::with_capacity(built_previews.previews.len());
    let mut pending = Vec::with_capacity(built_previews.previews.len());
    for (manifest, record) in built_previews.previews {
        manifests.push(manifest);
        pending.push(record);
    }
    let mut warnings = normalized.warnings.clone();
    warnings.extend(built_previews.warnings);
    let draft = ImportDraftItem {
        asset_class: normalized.asset_class,
        source_sha256: record.source_sha256.clone(),
        size_bytes: record.size_bytes,
        technical_facts: primary_facts,
        file_refs,
        frame_map: normalized.frame_map,
        sequences: normalized.sequences,
        frame_structure_summary: normalized.summary,
        metadata,
        placement,
        draft_previews: manifests,
    };
    Ok(PlanItemOutcome {
        result: ImportPlanItemResult {
            index,
            source: item.source.clone(),
            ok: true,
            error: None,
            warnings,
            draft: Some(draft),
        },
        record: Some(record),
        previews: pending,
    })
}

#[allow(clippy::too_many_arguments)]
fn process_non_png_plan_item(
    state: &CoreState,
    draft_id: &str,
    index: u32,
    item: &RawManifestItem,
    context: &SourceContext,
    validated_files: &[ValidatedFileSpec],
    tag_normalizer: &TagNormalizer,
    preview_options: &DraftPreviewOptions,
    file_name: String,
    primary_mime: String,
    primary_bytes: Vec<u8>,
    primary_sha: String,
    primary_size: u64,
    placement: Placement,
) -> PlanItemOutcome {
    let fail = |error: ApiError| PlanItemOutcome {
        result: ImportPlanItemResult {
            index,
            source: item.source.clone(),
            ok: false,
            error: Some(error),
            warnings: Vec::new(),
            draft: None,
        },
        record: None,
        previews: Vec::new(),
    };
    if let Some(spec) = &item.frame_structure
        && spec.mode != FrameStructureMode::None
    {
        return fail(
            ApiError::new(
                ErrorCode::InvalidRequest,
                "explicit frame_structure is not applicable to non-PNG packages",
            )
            .with_detail("field", "frame_structure")
            .with_detail("reason", "frame_structure_not_applicable"),
        );
    }
    if 1 + validated_files.len() > crate::content::MAX_CONTENT_PACKAGE_FILES {
        return fail(crate::content::limit_error(
            "package_files",
            "file package exceeds the file count limit",
            crate::content::MAX_CONTENT_PACKAGE_FILES,
        ));
    }
    let primary_relative =
        crate::content::normalize_reference(&item.source).unwrap_or_else(|| item.source.clone());
    let model_package = crate::content::model::primary_indicates_model_package(
        &primary_relative,
        &primary_mime,
        &primary_bytes,
    );
    let primary_facts =
        crate::content::neutral_facts(primary_mime.clone(), primary_size, primary_sha.clone());
    let mut package_files: Vec<crate::content::PackageFile> =
        Vec::with_capacity(1 + validated_files.len());
    package_files.push(crate::content::PackageFile {
        role: FileRole::Primary,
        ordinal: 0,
        relative_path: primary_relative,
        name: file_name.clone(),
        mime: primary_mime.clone(),
        bytes: primary_bytes,
        sha256: primary_sha.clone(),
        size_bytes: primary_size,
        technical_facts: primary_facts.clone(),
        pixels: None,
    });
    let mut texture_budget = crate::content::model::TextureBudget::new();
    let mut extra_records = Vec::with_capacity(validated_files.len());
    for spec in validated_files {
        let file_path = match context.resolve(state, &spec.source) {
            Ok(path) => path,
            Err(error) => {
                return fail(with_file_context(
                    error,
                    &spec.source,
                    spec.role,
                    spec.ordinal,
                ));
            }
        };
        if let Err(error) =
            context.verify_existing_file(&file_path, &spec.source, spec.role, spec.ordinal)
        {
            return fail(with_file_context(
                error,
                &spec.source,
                spec.role,
                spec.ordinal,
            ));
        }
        let (bytes, sha256, size_bytes) = match media::read_source_bytes(&file_path) {
            Ok(value) => value,
            Err(error) => {
                return fail(with_file_context(
                    error,
                    &spec.source,
                    spec.role,
                    spec.ordinal,
                ));
            }
        };
        if let Err(error) =
            context.check_upload_content(&spec.source, &sha256, size_bytes, spec.role, spec.ordinal)
        {
            return fail(error);
        }
        let mime = crate::content::mime_for_path_and_bytes(&spec.source, &bytes);
        let pixels = if mime == "image/png" {
            if model_package && let Err(error) = texture_budget.reserve_png_bytes(&bytes) {
                return fail(with_file_context(
                    error,
                    &spec.source,
                    spec.role,
                    spec.ordinal,
                ));
            }
            match media::decode_png_bytes(&bytes) {
                Ok(pixels) => Some(pixels),
                Err(error) => {
                    return fail(with_file_context(
                        error,
                        &spec.source,
                        spec.role,
                        spec.ordinal,
                    ));
                }
            }
        } else {
            None
        };
        let facts = match &pixels {
            Some(pixels) => pixels.image().technical_facts(sha256.clone(), size_bytes),
            None => crate::content::neutral_facts(mime.clone(), size_bytes, sha256.clone()),
        };
        let relative_path = crate::content::normalize_reference(&spec.source)
            .unwrap_or_else(|| spec.source.clone());
        extra_records.push(DraftExtraFileRecord {
            role: spec.role,
            ordinal: spec.ordinal,
            source: spec.source.clone(),
            name: spec.name.clone(),
            sha256: sha256.clone(),
            size_bytes,
            mime: mime.clone(),
            technical_facts: facts.clone(),
        });
        package_files.push(crate::content::PackageFile {
            role: spec.role,
            ordinal: spec.ordinal,
            relative_path,
            name: spec.name.clone(),
            mime,
            bytes,
            sha256,
            size_bytes,
            technical_facts: facts,
            pixels,
        });
    }
    let temp_dir = state.library.root().join("tmp").join("content");
    let parsed =
        match crate::content::parse_package(&package_files[0], &package_files[1..], &temp_dir) {
            Ok(parsed) => parsed,
            Err(error) => return fail(error),
        };
    let metadata = match parse_import_metadata(item.metadata.as_ref()) {
        Ok(mut metadata) => {
            metadata.tags = tag_normalizer.normalize_all(&metadata.tags);
            metadata
        }
        Err(error) => return fail(error),
    };
    let file_refs: Vec<FileRefView> = package_files
        .iter()
        .map(|file| FileRefView {
            role: file.role,
            ordinal: file.ordinal,
            name: file.name.clone(),
            mime: file.mime.clone(),
            blob_sha256: file.sha256.clone(),
            size_bytes: file.size_bytes,
            relative_path: Some(file.relative_path.clone()),
            technical_facts: Some(file.technical_facts.clone()),
        })
        .collect();
    let preview_files: Vec<PreviewFilePixels> = package_files
        .iter()
        .filter_map(|file| {
            let pixels = file.pixels.clone()?;
            Some(PreviewFilePixels {
                info: PreviewFileInfo {
                    role: file.role,
                    ordinal: file.ordinal,
                    blob_sha256: file.sha256.clone(),
                    width: pixels.width,
                    height: pixels.height,
                },
                pixels: Arc::new(pixels),
            })
        })
        .collect();
    let deferred = matches!(
        parsed.asset_class,
        AssetClass::TimedMedia | AssetClass::Model
    );
    let record = DraftItemRecord {
        index,
        source: item.source.clone(),
        file_name,
        asset_class: parsed.asset_class,
        source_sha256: primary_sha,
        size_bytes: primary_size,
        mime: primary_mime,
        technical_facts: primary_facts.clone(),
        extra_files: extra_records,
        content: if deferred { None } else { Some(parsed.clone()) },
        content_deferred: deferred,
        frame_map: parsed.frame_map.clone(),
        sequences: parsed.sequences.clone(),
        default_sequence: parsed.default_sequence.clone(),
        frame_structure_summary: parsed.frame_structure_summary.clone(),
        metadata: metadata.clone(),
        placement: placement.clone(),
    };
    let built_previews = if parsed.frame_map.mode != FrameStructureMode::None
        && !parsed.frame_map.frames.is_empty()
    {
        match build_draft_previews(
            state,
            draft_id,
            index,
            &record,
            &preview_files,
            preview_options,
        ) {
            Ok(built) => built,
            Err(error) => return fail(error),
        }
    } else {
        DraftPreviewBuild {
            previews: Vec::new(),
            warnings: Vec::new(),
        }
    };
    let mut warnings: Vec<ImportWarning> = parsed
        .warnings
        .iter()
        .map(|warning| ImportWarning {
            code: warning.code.clone(),
            message: warning.message.clone(),
            details: warning.details.clone(),
        })
        .collect();
    warnings.extend(built_previews.warnings);
    let mut manifests = Vec::with_capacity(built_previews.previews.len());
    let mut pending = Vec::with_capacity(built_previews.previews.len());
    for (manifest, record) in built_previews.previews {
        manifests.push(manifest);
        pending.push(record);
    }
    let draft = ImportDraftItem {
        asset_class: parsed.asset_class,
        source_sha256: record.source_sha256.clone(),
        size_bytes: record.size_bytes,
        technical_facts: primary_facts,
        file_refs,
        frame_map: parsed.frame_map,
        sequences: parsed.sequences,
        frame_structure_summary: parsed.frame_structure_summary,
        metadata,
        placement,
        draft_previews: manifests,
    };
    PlanItemOutcome {
        result: ImportPlanItemResult {
            index,
            source: item.source.clone(),
            ok: true,
            error: None,
            warnings,
            draft: Some(draft),
        },
        record: Some(record),
        previews: pending,
    }
}

fn remove_preview_files(library_root: &Path, preview_ids: &[String]) {
    for preview_id in preview_ids {
        let path = preview::preview_file_path(library_root, preview_id);
        let _ = fs::remove_file(path);
    }
}

// ---------------------------------------------------------------------------
// assets.import.plan
// ---------------------------------------------------------------------------

pub(crate) fn plan(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match plan_inner(state, auth, values, idempotency_key, request_id) {
        Ok((value, audit_written)) => (Ok(value), audit_written),
        Err(error) => (Err(error), false),
    }
}

fn plan_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<(Value, bool), ApiError> {
    const METHOD: &str = "assets.import.plan";
    let raw: RawImportPlanParams = params::deserialize(values)?;
    if raw.manifest.items.is_empty() {
        return Err(params::invalid_params("manifest items must not be empty")
            .with_detail("field", "items")
            .with_detail("reason", "empty_batch"));
    }
    if raw.manifest.items.len() > MAX_BATCH_ITEMS {
        return Err(
            params::invalid_params("manifest exceeds maximum item count")
                .with_detail("field", "items")
                .with_detail("reason", "batch_too_large")
                .with_detail("max_items", MAX_BATCH_ITEMS),
        );
    }
    let (source_kind, root_id, upload_id) = match (&raw.root_id, &raw.upload_id) {
        (Some(root_id), None) => ("root".to_string(), root_id.clone(), None),
        (None, Some(upload_id)) => ("upload".to_string(), String::new(), Some(upload_id.clone())),
        (Some(_), Some(_)) => {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "root_id and upload_id are mutually exclusive",
            )
            .with_detail("field", "upload_id")
            .with_detail("reason", "conflicting_source"));
        }
        (None, None) => {
            return Err(
                params::invalid_params("exactly one of root_id or upload_id is required")
                    .with_detail("field", "root_id")
                    .with_detail("reason", "missing_field"),
            );
        }
    };
    let preview_options = match &raw.preview_options {
        Some(options) => {
            if let Some(columns) = options.columns
                && !(MIN_PREVIEW_COLUMNS..=MAX_PREVIEW_COLUMNS).contains(&columns)
            {
                return Err(params::invalid_params("columns must be between 1 and 16")
                    .with_detail("field", "preview_options.columns")
                    .with_detail("reason", "out_of_range")
                    .with_detail("min", MIN_PREVIEW_COLUMNS)
                    .with_detail("max", MAX_PREVIEW_COLUMNS));
            }
            DraftPreviewOptions {
                background: options
                    .background
                    .unwrap_or(PreviewBackground::Checkerboard),
                columns: options.columns,
                render_previews: options.render_previews.unwrap_or(true),
            }
        }
        None => DraftPreviewOptions {
            background: PreviewBackground::Checkerboard,
            columns: None,
            render_previews: true,
        },
    };
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);

    let source_context = {
        let mut conn = state.db.lock();
        let tx = db::map_db("transaction begin", conn.transaction())?;
        if let Some(key) = idempotency_key
            && let Some(replayed) =
                store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
        {
            db::map_db("transaction commit", tx.commit())?;
            return Ok((replayed, false));
        }
        let context = match &upload_id {
            Some(upload_id) => {
                let resolved = upload::resolve_for_use(
                    &tx,
                    state.library.root(),
                    upload_id,
                    auth,
                    now,
                    &now_text,
                )?;
                SourceContext::upload(resolved)
            }
            None => {
                let root = import_roots::find_root(&tx, &root_id)?.ok_or_else(not_found)?;
                SourceContext::root(root_id.clone(), root.path)
            }
        };
        db::map_db("transaction commit", tx.commit())?;
        context
    };

    let draft_id = uuid::Uuid::new_v4().to_string();
    let expires_epoch = now + DRAFT_RETENTION_SECONDS;
    let expires_at = format_epoch(expires_epoch);
    let owner = DraftOwnerInfo::from_auth(auth);

    let tag_normalizer = {
        let conn = state.db.lock();
        crate::controlled_terms::load_normalizer(&conn)?
    };
    let mut results = Vec::with_capacity(raw.manifest.items.len());
    let mut records = Vec::new();
    let mut precheck_failures = Vec::new();
    let mut previews = Vec::new();
    for (index, item) in raw.manifest.items.iter().enumerate() {
        let outcome = process_plan_item(
            state,
            auth,
            &draft_id,
            index as u32,
            &source_context,
            item,
            &tag_normalizer,
            &preview_options,
        )?;
        if let Some(record) = outcome.record {
            records.push(record);
        }
        if !outcome.result.ok
            && let Some(error) = outcome.result.error.clone()
        {
            precheck_failures.push(DraftPrecheckFailureRecord {
                index: outcome.result.index,
                source: outcome.result.source.clone(),
                error,
            });
        }
        results.extend([outcome.result]);
        previews.extend(outcome.previews);
    }
    let pending_preview_ids: Vec<String> = previews
        .iter()
        .map(|preview| preview.preview_id.clone())
        .collect();
    let success_count = results.iter().filter(|item| item.ok).count() as u32;
    let failure_count = results.iter().filter(|item| !item.ok).count() as u32;
    let status = if failure_count == 0 {
        BatchStatus::Succeeded
    } else if success_count == 0 {
        BatchStatus::Failed
    } else {
        BatchStatus::Partial
    };
    let plan_json = serde_json::to_string(&DraftPlan {
        items: records,
        precheck_failures,
    })
    .map_err(|error| db::internal_error("draft plan encode", error))?;
    let result = ImportPlanResult {
        draft_id: draft_id.clone(),
        expires_at: expires_at.clone(),
        items: results,
        success_count,
        failure_count,
        status,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| db::internal_error("result encode", error))?;

    let mut cleanup_on_replay = false;
    let transaction_result: Result<(), ApiError> = (|| {
        let mut conn = state.db.lock();
        let tx = db::map_db("transaction begin", conn.transaction())?;
        if let Some(key) = idempotency_key
            && let Some(replayed) =
                store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
        {
            db::map_db("transaction commit", tx.commit())?;
            // The concurrently created draft must not persist; files are
            // cleaned after releasing the lock.
            cleanup_on_replay = true;
            let _ = replayed;
            return Err(ApiError::new(ErrorCode::Internal, "__replayed__"));
        }
        db::map_db(
            "import draft insert",
            tx.execute(
                "INSERT INTO import_drafts(
                    draft_id, owner_kind, owner_session_id, principal_kind, principal_id,
                    adapter, root_id, plan_json, created_at, expires_at, expires_epoch,
                    status, committed_job_id, committed_at, source_kind, upload_id
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 'open', NULL, NULL,
                           ?12, ?13)",
                params![
                    draft_id,
                    owner.owner_kind,
                    owner.owner_session_id,
                    owner.principal_kind,
                    owner.principal_id,
                    owner.adapter,
                    root_id,
                    plan_json,
                    now_text,
                    expires_at,
                    expires_epoch,
                    source_kind,
                    upload_id,
                ],
            ),
        )?;
        for preview in &previews {
            db::map_db(
                "draft preview insert",
                tx.execute(
                    "INSERT INTO draft_previews(
                        preview_id, draft_id, item_index, manifest_json, relative_path,
                        content_sha256, generated_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        preview.preview_id,
                        draft_id,
                        preview.item_index as i64,
                        preview.manifest_json,
                        preview.relative_path,
                        preview.content_sha256,
                        now_text,
                    ],
                ),
            )?;
        }
        let resource = format!("draft:{draft_id}");
        store::insert_audit(
            &tx,
            &auth.audit_record(
                &now_text,
                request_id,
                METHOD,
                Some(&resource),
                "ok",
                None,
                json!({
                    "draft_id": draft_id,
                    "root_id": root_id,
                    "upload_id": upload_id,
                    "source_kind": source_kind,
                    "preview_options": {
                        "background": preview::background_as_str(preview_options.background),
                        "columns": preview_options.columns,
                        "render_previews": preview_options.render_previews,
                    },
                    "success_count": success_count,
                    "failure_count": failure_count,
                }),
            ),
        )
        .map_err(|error| db::internal_error("audit insert", error))?;
        if let Some(key) = idempotency_key {
            store::record_idempotency(
                &tx,
                &principal,
                METHOD,
                key,
                &hash,
                &value,
                &now_text,
                now + IDEMPOTENCY_RETENTION_SECONDS as i64,
            )?;
        }
        fault::trigger("tx.after_authority_writes_before_commit");
        db::map_db("transaction commit", tx.commit())?;
        Ok(())
    })();
    if cleanup_on_replay {
        remove_preview_files(state.library.root(), &pending_preview_ids);
        let mut conn = state.db.lock();
        let tx = db::map_db("transaction begin", conn.transaction())?;
        if let Some(key) = idempotency_key {
            let replayed = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?;
            db::map_db("transaction commit", tx.commit())?;
            if let Some(replayed) = replayed {
                return Ok((replayed, false));
            }
        }
        return Err(ApiError::new(
            ErrorCode::Internal,
            "idempotency replay lost",
        ));
    }
    if let Err(error) = transaction_result {
        remove_preview_files(state.library.root(), &pending_preview_ids);
        return Err(error);
    }
    fault::trigger("response.after_commit_before_send");
    Ok((value, true))
}

// ---------------------------------------------------------------------------
// assets.import.commit
// ---------------------------------------------------------------------------

pub(crate) fn commit(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match commit_inner(state, auth, values, idempotency_key, request_id) {
        Ok((value, audit_written)) => (Ok(value), audit_written),
        Err(error) => (Err(error), false),
    }
}

#[allow(clippy::type_complexity)]
fn commit_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<(Value, bool), ApiError> {
    const METHOD: &str = "assets.import.commit";
    let parsed: ImportCommitParams = params::deserialize(values)?;
    if parsed.draft_id.is_empty() {
        return Err(params::invalid_params("draft_id must not be empty")
            .with_detail("field", "draft_id")
            .with_detail("reason", "invalid_value"));
    }
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);

    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
        return Ok((replayed, false));
    }
    let row: Option<(
        String,
        Option<String>,
        String,
        String,
        Option<String>,
        String,
        String,
        i64,
        String,
        String,
        Option<String>,
        String,
        String,
        Option<String>,
    )> = db::map_db(
        "import draft lookup",
        tx.query_row(
            "SELECT owner_kind, owner_session_id, principal_kind, principal_id, adapter,
                    root_id, plan_json, expires_epoch, expires_at, status, committed_job_id,
                    created_at, source_kind, upload_id
             FROM import_drafts WHERE draft_id = ?1",
            params![parsed.draft_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                    row.get(9)?,
                    row.get(10)?,
                    row.get(11)?,
                    row.get(12)?,
                    row.get(13)?,
                ))
            },
        )
        .optional(),
    )?;
    let Some((
        owner_kind,
        owner_session_id,
        _principal_kind,
        _principal_id,
        _adapter,
        _root_id,
        plan_json,
        expires_epoch,
        expires_at,
        status,
        committed_job_id,
        _created_at,
        source_kind,
        upload_id,
    )) = row
    else {
        return Err(not_found());
    };
    if !draft_visible_to(auth, &owner_kind, owner_session_id.as_deref()) {
        return Err(not_found());
    }
    if status == "committed" || committed_job_id.is_some() {
        return Err(
            ApiError::new(ErrorCode::Conflict, "draft was already committed")
                .with_detail("reason", "draft_already_committed")
                .with_detail("job_id", committed_job_id.unwrap_or_default()),
        );
    }
    if expires_epoch <= now || expires_at <= now_text {
        return Err(draft_expired_error());
    }
    let plan: DraftPlan = serde_json::from_str(&plan_json)
        .map_err(|error| db::internal_error("draft plan decode", error))?;
    if plan.items.is_empty() {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "draft has no successful items to commit",
        )
        .with_detail("reason", "draft_empty"));
    }
    let upload_to_consume = if source_kind == "upload" {
        let Some(upload_id) = upload_id.clone() else {
            return Err(
                ApiError::new(ErrorCode::Conflict, "upload session is unavailable")
                    .with_detail("reason", "upload_unavailable"),
            );
        };
        if upload::resolve_for_use(&tx, state.library.root(), &upload_id, auth, now, &now_text)
            .is_err()
        {
            return Err(
                ApiError::new(ErrorCode::Conflict, "upload session is unavailable")
                    .with_detail("reason", "upload_unavailable"),
            );
        }
        Some(upload_id)
    } else {
        None
    };
    let job_id = jobs::new_job_id();
    let owner_kind_enum = if owner_kind == "admin" {
        JobOwnerKind::Admin
    } else {
        JobOwnerKind::Session
    };
    let library_visible = owner_kind_enum == JobOwnerKind::Admin;
    let total_items = plan.items.len() + plan.precheck_failures.len();
    let mut item_inputs: Vec<JobItemInput> = plan
        .items
        .iter()
        .map(|record| JobItemInput {
            index: record.index,
            payload: json!({ "source": record.source }),
        })
        .chain(plan.precheck_failures.iter().map(|failure| JobItemInput {
            index: failure.index,
            payload: json!({ "source": failure.source, "precheck_failed": true }),
        }))
        .collect();
    item_inputs.sort_by_key(|item| item.index);
    jobs::insert_job(
        &tx,
        &NewJob {
            job_id: job_id.clone(),
            kind: JobKind::ImportCommit,
            owner_kind: owner_kind_enum,
            owner_session_id: if owner_kind_enum == JobOwnerKind::Session {
                owner_session_id.clone()
            } else {
                None
            },
            library_visible,
            total: total_items as u32,
            payload: json!({ "draft_id": parsed.draft_id }),
            created_at: now_text.clone(),
        },
        &item_inputs,
    )?;
    let preview_paths: Vec<String> = {
        let mut statement = db::map_db(
            "draft preview list prepare",
            tx.prepare("SELECT relative_path FROM draft_previews WHERE draft_id = ?1"),
        )?;
        let rows = statement
            .query_map(params![parsed.draft_id], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        db::map_db("draft preview list", rows)?
    };
    db::map_db(
        "draft preview delete",
        tx.execute(
            "DELETE FROM draft_previews WHERE draft_id = ?1",
            params![parsed.draft_id],
        ),
    )?;
    db::map_db(
        "draft commit update",
        tx.execute(
            "UPDATE import_drafts
             SET status = 'committed', committed_job_id = ?1, committed_at = ?2
             WHERE draft_id = ?3 AND status = 'open'",
            params![job_id, now_text, parsed.draft_id],
        ),
    )?;
    if let Some(upload_id) = &upload_to_consume {
        upload::consume_in_tx(&tx, upload_id, Some(&job_id), &now_text)?;
    }
    let resource = format!("draft:{}", parsed.draft_id);
    store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some(&resource),
            "ok",
            None,
            json!({
                "draft_id": parsed.draft_id,
                "job_id": job_id,
                "total_items": total_items,
            }),
        ),
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    let result = ImportCommitResult {
        job_id: job_id.clone(),
        draft_id: parsed.draft_id.clone(),
        status: JobStatus::Queued,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| db::internal_error("result encode", error))?;
    if let Some(key) = idempotency_key {
        store::record_idempotency(
            &tx,
            &principal,
            METHOD,
            key,
            &hash,
            &value,
            &now_text,
            now + IDEMPOTENCY_RETENTION_SECONDS as i64,
        )?;
    }
    fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    let library_root = state.library.root().to_path_buf();
    for relative_path in preview_paths {
        let _ = fs::remove_file(library_root.join(relative_path));
    }
    fault::trigger("response.after_commit_before_send");
    Ok((value, true))
}

// ---------------------------------------------------------------------------
// import_commit job runner
// ---------------------------------------------------------------------------

pub struct ImportCommitRunner;

pub fn register_default_runner() {
    jobs::register_runner(Arc::new(ImportCommitRunner));
}

struct RunnerDraft {
    draft_id: String,
    root_id: String,
    source_kind: String,
    upload_id: Option<String>,
    owner: DraftOwnerInfo,
    items: Vec<DraftItemRecord>,
    precheck_failures: Vec<DraftPrecheckFailureRecord>,
}

#[allow(clippy::type_complexity)]
fn load_runner_draft(state: &CoreState, job: &ClaimedJob) -> Result<RunnerDraft, ApiError> {
    let draft_id = job
        .payload
        .get("draft_id")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "job payload missing draft_id"))?
        .to_string();
    let conn = state.db.lock();
    let row: Option<(
        String,
        String,
        Option<String>,
        String,
        String,
        Option<String>,
        String,
        String,
        String,
        Option<String>,
    )> = db::map_db(
        "runner draft lookup",
        conn.query_row(
            "SELECT root_id, owner_kind, owner_session_id, principal_kind, principal_id,
                    adapter, plan_json, status, source_kind, upload_id
             FROM import_drafts WHERE draft_id = ?1",
            params![draft_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                    row.get(9)?,
                ))
            },
        )
        .optional(),
    )?;
    let Some((
        root_id,
        owner_kind,
        owner_session_id,
        principal_kind,
        principal_id,
        adapter,
        plan_json,
        _status,
        source_kind,
        upload_id,
    )) = row
    else {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "import draft disappeared",
        ));
    };
    let plan: DraftPlan = serde_json::from_str(&plan_json)
        .map_err(|error| db::internal_error("draft plan decode", error))?;
    Ok(RunnerDraft {
        draft_id,
        root_id,
        source_kind,
        upload_id,
        owner: DraftOwnerInfo {
            owner_kind,
            owner_session_id,
            principal_kind,
            principal_id,
            adapter,
        },
        items: plan.items,
        precheck_failures: plan.precheck_failures,
    })
}

fn conflict_source_changed(
    source: &str,
    actual_sha256: Option<&str>,
    actual_size: Option<u64>,
) -> ApiError {
    let mut error = ApiError::new(ErrorCode::Conflict, "source file changed since plan")
        .with_detail("reason", "source_changed")
        .with_detail("source", source);
    if let Some(hash) = actual_sha256 {
        error = error
            .with_detail("actual_sha256", hash)
            .with_detail("sha256", hash);
    }
    if let Some(size) = actual_size {
        error = error.with_detail("actual_size_bytes", size);
    }
    error
}

pub(crate) fn conflict_source_changed_with_role(
    source: &str,
    actual_sha256: Option<&str>,
    actual_size: Option<u64>,
    role: FileRole,
    ordinal: u32,
) -> ApiError {
    conflict_source_changed(source, actual_sha256, actual_size)
        .with_detail("file_role", role_as_str(role))
        .with_detail("file_ordinal", ordinal)
}

fn root_not_authorized_error() -> ApiError {
    ApiError::new(ErrorCode::OutOfScope, "import root is no longer authorized")
        .with_detail("reason", "root_not_authorized")
}

fn record_failure(
    state: &CoreState,
    job_id: &str,
    draft: &RunnerDraft,
    index: u32,
    source: &str,
    error: ApiError,
) -> Result<(), ApiError> {
    let now_text = now_rfc3339();
    let item_result = ImportCommitItemResult {
        index,
        source: source.to_string(),
        ok: false,
        asset_id: None,
        version_id: None,
        error: Some(error.clone()),
    };
    let value = serde_json::to_value(&item_result)
        .map_err(|err| db::internal_error("job item encode", err))?;
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    jobs::mark_item_failed(&tx, job_id, index, &value, &now_text)?;
    let resource = format!("asset_import:{}", draft.draft_id);
    store::insert_audit(
        &tx,
        &store::AuditRecord {
            at: &now_text,
            principal_kind: Some(&draft.owner.principal_kind),
            principal_id: Some(&draft.owner.principal_id),
            session_id: draft.owner.owner_session_id.as_deref(),
            adapter: draft.owner.adapter.as_deref(),
            request_id: Some(job_id),
            command: "assets.import.commit",
            resource: Some(&resource),
            result: error.code.as_str(),
            error_code: Some(error.code.as_str()),
            detail: json!({
                "job_id": job_id,
                "draft_id": draft.draft_id,
                "index": index,
                "source": source,
                "error_code": error.code.as_str(),
            }),
        },
    )
    .map_err(|err| db::internal_error("audit insert", err))?;
    db::map_db("transaction commit", tx.commit())?;
    Ok(())
}

fn record_item_failure(
    state: &CoreState,
    job_id: &str,
    draft: &RunnerDraft,
    record: &DraftItemRecord,
    error: ApiError,
) -> Result<(), ApiError> {
    record_failure(state, job_id, draft, record.index, &record.source, error)
}

#[derive(Debug)]
enum ItemFailure {
    Deterministic(ApiError),
    Transient(ApiError),
}

struct CommitSourceFile {
    role: FileRole,
    ordinal: u32,
    source: String,
    name: String,
    source_sha256: String,
    size_bytes: u64,
    mime: String,
    relative_path: Option<String>,
    technical_facts: TechnicalFacts,
}

struct StagedCommitFile {
    role: FileRole,
    ordinal: u32,
    name: String,
    mime: String,
    relative_path: Option<String>,
    technical_facts: TechnicalFacts,
    placed: blob::PlacedBlob,
}

enum RunnerSource {
    Root { root_path: String },
    Upload { base_dir: PathBuf },
}

impl RunnerSource {
    fn resolve(&self, state: &CoreState, source: &str) -> Result<PathBuf, ApiError> {
        match self {
            RunnerSource::Root { root_path } => {
                resolve_import_source_for_import(state, Path::new(root_path), source)
            }
            RunnerSource::Upload { base_dir } => {
                upload::validate_source_relative_path(source)?;
                upload::resolve_upload_source_path(base_dir, source)
            }
        }
    }
}

fn runner_source(state: &CoreState, draft: &RunnerDraft) -> Result<RunnerSource, ItemFailure> {
    if draft.source_kind == "upload" {
        let Some(upload_id) = draft.upload_id.as_deref() else {
            return Err(ItemFailure::Transient(ApiError::new(
                ErrorCode::Internal,
                "upload draft is missing upload_id",
            )));
        };
        Ok(RunnerSource::Upload {
            base_dir: upload::upload_dir_path(state.library.root(), upload_id),
        })
    } else {
        let root_path: Option<String> = {
            let conn = state.db.lock();
            import_roots::find_root(&conn, &draft.root_id)
                .map_err(ItemFailure::Transient)?
                .map(|root| root.path)
        };
        let Some(root_path) = root_path else {
            return Err(ItemFailure::Deterministic(root_not_authorized_error()));
        };
        if !Path::new(&root_path).is_dir() {
            return Err(ItemFailure::Deterministic(root_not_authorized_error()));
        }
        Ok(RunnerSource::Root { root_path })
    }
}

fn commit_item(
    state: &CoreState,
    job: &ClaimedJob,
    draft: &RunnerDraft,
    record: &DraftItemRecord,
) -> Result<(), ItemFailure> {
    let source = runner_source(state, draft)?;
    let package_relative_path = |source_path: &str| -> Option<String> {
        if record.content.is_some() || record.content_deferred {
            Some(
                crate::content::normalize_reference(source_path)
                    .unwrap_or_else(|| source_path.to_string()),
            )
        } else {
            None
        }
    };
    let mut planned = Vec::with_capacity(1 + record.extra_files.len());
    planned.push(CommitSourceFile {
        role: FileRole::Primary,
        ordinal: 0,
        source: record.source.clone(),
        name: record.file_name.clone(),
        source_sha256: record.source_sha256.clone(),
        size_bytes: record.size_bytes,
        mime: record.mime.clone(),
        relative_path: package_relative_path(&record.source),
        technical_facts: record.technical_facts.clone(),
    });
    for extra in &record.extra_files {
        planned.push(CommitSourceFile {
            role: extra.role,
            ordinal: extra.ordinal,
            source: extra.source.clone(),
            name: extra.name.clone(),
            source_sha256: extra.sha256.clone(),
            size_bytes: extra.size_bytes,
            mime: extra.mime.clone(),
            relative_path: package_relative_path(&extra.source),
            technical_facts: extra.technical_facts.clone(),
        });
    }
    let use_raw_staging = record.mime != "image/png";
    let mut resolved = Vec::with_capacity(planned.len());
    for file in planned {
        let source_path = match source.resolve(state, &file.source) {
            Ok(path) => path,
            Err(error) => {
                return Err(ItemFailure::Deterministic(with_file_context(
                    error,
                    &file.source,
                    file.role,
                    file.ordinal,
                )));
            }
        };
        match media::file_sha256(&source_path) {
            Ok((actual_sha, actual_size)) => {
                if actual_sha != file.source_sha256 || actual_size != file.size_bytes {
                    return Err(ItemFailure::Deterministic(
                        conflict_source_changed_with_role(
                            &file.source,
                            Some(&actual_sha),
                            Some(actual_size),
                            file.role,
                            file.ordinal,
                        ),
                    ));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(ItemFailure::Deterministic(not_found()));
            }
            Err(_) => {
                return Err(ItemFailure::Transient(ApiError::new(
                    ErrorCode::Internal,
                    "failed to read source file",
                )));
            }
        }
        resolved.push((file, source_path));
    }
    let deferred_parsed: Option<crate::content::ParsedContent> = if record.content_deferred {
        let parsed = (|| -> Result<crate::content::ParsedContent, ItemFailure> {
            let model_package = record.asset_class == AssetClass::Model;
            let mut texture_budget = crate::content::model::TextureBudget::new();
            let mut package_files = Vec::with_capacity(resolved.len());
            for (file, source_path) in &resolved {
                let (bytes, sha256, size_bytes) = match media::read_source_bytes(source_path) {
                    Ok(value) => value,
                    Err(error) if error.code == ErrorCode::NotFound => {
                        return Err(ItemFailure::Deterministic(not_found()));
                    }
                    Err(_) => {
                        return Err(ItemFailure::Deterministic(
                            conflict_source_changed_with_role(
                                &file.source,
                                None,
                                None,
                                file.role,
                                file.ordinal,
                            ),
                        ));
                    }
                };
                if sha256 != file.source_sha256 || size_bytes != file.size_bytes {
                    return Err(ItemFailure::Deterministic(
                        conflict_source_changed_with_role(
                            &file.source,
                            Some(&sha256),
                            Some(size_bytes),
                            file.role,
                            file.ordinal,
                        ),
                    ));
                }
                let pixels = if file.mime == "image/png" {
                    if model_package && let Err(error) = texture_budget.reserve_png_bytes(&bytes) {
                        return Err(ItemFailure::Deterministic(with_file_context(
                            error,
                            &file.source,
                            file.role,
                            file.ordinal,
                        )));
                    }
                    Some(media::decode_png_bytes(&bytes).map_err(|error| {
                        ItemFailure::Deterministic(with_file_context(
                            error,
                            &file.source,
                            file.role,
                            file.ordinal,
                        ))
                    })?)
                } else {
                    None
                };
                let relative_path =
                    package_relative_path(&file.source).unwrap_or_else(|| file.source.clone());
                package_files.push(crate::content::PackageFile {
                    role: file.role,
                    ordinal: file.ordinal,
                    relative_path,
                    name: file.name.clone(),
                    mime: file.mime.clone(),
                    bytes,
                    sha256,
                    size_bytes,
                    technical_facts: file.technical_facts.clone(),
                    pixels,
                });
            }
            let Some(primary) = package_files.first().cloned() else {
                return Err(ItemFailure::Deterministic(ApiError::new(
                    ErrorCode::Internal,
                    "draft has no source files",
                )));
            };
            let temp_dir = state.library.root().join("tmp").join("content");
            let parsed = crate::content::parse_package(&primary, &package_files[1..], &temp_dir)
                .map_err(ItemFailure::Deterministic)?;
            if parsed.asset_class != record.asset_class {
                return Err(ItemFailure::Deterministic(
                    ApiError::new(ErrorCode::Conflict, "source content changed since plan")
                        .with_detail("reason", "source_changed")
                        .with_detail("source", record.source.clone()),
                ));
            }
            Ok(parsed)
        })()?;
        Some(parsed)
    } else {
        None
    };
    let mut staged_files = Vec::with_capacity(resolved.len());
    for (file, source_path) in resolved {
        let (sha256, size_bytes, placed) = if use_raw_staging {
            let staged = match blob::stage_raw_source_file(
                state.library.root(),
                &source_path,
                file.name.clone(),
                file.mime.clone(),
            ) {
                Ok(staged) => staged,
                Err(error) if error.code == ErrorCode::NotFound => {
                    return Err(ItemFailure::Deterministic(not_found()));
                }
                Err(error) if error.code == ErrorCode::Internal => {
                    return Err(ItemFailure::Transient(error));
                }
                Err(_error) => {
                    return Err(ItemFailure::Deterministic(
                        conflict_source_changed_with_role(
                            &file.source,
                            None,
                            None,
                            file.role,
                            file.ordinal,
                        ),
                    ));
                }
            };
            let sha256 = staged.sha256.clone();
            let size_bytes = staged.size_bytes;
            let placed = match staged.finalize() {
                Ok(placed) => placed,
                Err(error)
                    if error.code == ErrorCode::Internal
                        || error.code == ErrorCode::RateLimited =>
                {
                    return Err(ItemFailure::Transient(error));
                }
                Err(error) => return Err(ItemFailure::Deterministic(error)),
            };
            (sha256, size_bytes, placed)
        } else {
            let staged = match blob::stage_source_file(
                state.library.root(),
                &source_path,
                file.name.clone(),
            ) {
                Ok(staged) => staged,
                Err(error) if error.code == ErrorCode::NotFound => {
                    return Err(ItemFailure::Deterministic(not_found()));
                }
                Err(error) if error.code == ErrorCode::Internal => {
                    return Err(ItemFailure::Transient(error));
                }
                Err(_error) => {
                    return Err(ItemFailure::Deterministic(
                        conflict_source_changed_with_role(
                            &file.source,
                            None,
                            None,
                            file.role,
                            file.ordinal,
                        ),
                    ));
                }
            };
            let sha256 = staged.sha256.clone();
            let size_bytes = staged.size_bytes;
            let placed = match staged.finalize() {
                Ok(placed) => placed,
                Err(error)
                    if error.code == ErrorCode::Internal
                        || error.code == ErrorCode::RateLimited =>
                {
                    return Err(ItemFailure::Transient(error));
                }
                Err(error) => return Err(ItemFailure::Deterministic(error)),
            };
            (sha256, size_bytes, placed)
        };
        if sha256 != file.source_sha256 || size_bytes != file.size_bytes {
            return Err(ItemFailure::Deterministic(
                conflict_source_changed_with_role(
                    &file.source,
                    Some(&sha256),
                    Some(size_bytes),
                    file.role,
                    file.ordinal,
                ),
            ));
        }
        staged_files.push(StagedCommitFile {
            role: file.role,
            ordinal: file.ordinal,
            name: file.name,
            mime: file.mime,
            relative_path: file.relative_path,
            technical_facts: file.technical_facts,
            placed,
        });
    }
    let now_text = now_rfc3339();
    let asset_id = uuid::Uuid::new_v4().to_string();
    let version_id = uuid::Uuid::new_v4().to_string();
    let file_refs: Vec<FileRefView> = staged_files
        .iter()
        .map(|file| FileRefView {
            role: file.role,
            ordinal: file.ordinal,
            name: file.name.clone(),
            mime: file.mime.clone(),
            blob_sha256: file.placed.sha256.clone(),
            size_bytes: file.placed.size_bytes,
            relative_path: file.relative_path.clone(),
            technical_facts: Some(file.technical_facts.clone()),
        })
        .collect();
    let field_source = draft.owner.field_source(&now_text);
    let created_by = draft.owner.actor_ref();
    let event_actor = json!({
        "principal_kind": draft.owner.principal_kind.clone(),
        "principal_id": draft.owner.principal_id.clone(),
        "session_id": draft.owner.owner_session_id.clone(),
        "adapter": draft.owner.adapter.clone(),
    });
    let result = (|| -> Result<Value, ApiError> {
        let mut conn = state.db.lock();
        let tx = db::map_db("transaction begin", conn.transaction())?;
        let item_status: Option<String> = db::map_db(
            "job item status read",
            tx.query_row(
                "SELECT status FROM job_items WHERE job_id = ?1 AND item_index = ?2",
                params![job.job_id, record.index],
                |row| row.get(0),
            )
            .optional(),
        )?;
        if item_status.as_deref() != Some("pending") {
            db::map_db("transaction commit", tx.commit())?;
            return Ok(Value::Null);
        }
        // Recheck at commit time so concurrent moves or another item in the
        // same batch cannot create a second active holder at the same path.
        if !placement::is_root(&record.placement.path)
            && let Some(owner) =
                placement::find_active_placement_owner(&tx, &record.placement.path, None)?
        {
            return Err(placement::placement_conflict_error(
                &owner,
                &record.placement.path,
            ));
        }
        assets::insert_initial_asset(
            &tx,
            &asset_id,
            &version_id,
            record.asset_class,
            &record.placement.path,
            &record.metadata,
            &now_text,
            &created_by,
            &file_refs,
            &record.technical_facts,
            &record.frame_map,
            &record.sequences,
            record.default_sequence.as_deref(),
            &record.frame_structure_summary,
            &field_source,
            Some(&event_actor),
        )?;
        if let Some(parsed) = record.content.as_ref().or(deferred_parsed.as_ref()) {
            crate::content::insert_parsed_content_tx(
                &tx,
                &version_id,
                &asset_id,
                parsed,
                &now_text,
            )?;
        }
        crate::analysis::on_version_created_tx(&tx, &asset_id, &version_id, &now_text)?;
        let resource = format!("asset:{asset_id}");
        store::insert_audit(
            &tx,
            &store::AuditRecord {
                at: &now_text,
                principal_kind: Some(&draft.owner.principal_kind),
                principal_id: Some(&draft.owner.principal_id),
                session_id: draft.owner.owner_session_id.as_deref(),
                adapter: draft.owner.adapter.as_deref(),
                request_id: Some(&job.job_id),
                command: "assets.import.commit",
                resource: Some(&resource),
                result: "ok",
                error_code: None,
                detail: json!({
                    "job_id": job.job_id,
                    "draft_id": draft.draft_id,
                    "asset_id": asset_id,
                    "version_id": version_id,
                    "index": record.index,
                    "source": record.source,
                    "placement": record.placement.path,
                }),
            },
        )
        .map_err(|error| db::internal_error("audit insert", error))?;
        let item_result = ImportCommitItemResult {
            index: record.index,
            source: record.source.clone(),
            ok: true,
            asset_id: Some(asset_id.clone()),
            version_id: Some(version_id.clone()),
            error: None,
        };
        let item_value = serde_json::to_value(&item_result)
            .map_err(|error| db::internal_error("job item encode", error))?;
        jobs::mark_item_succeeded(
            &tx,
            &job.job_id,
            record.index,
            Some(&asset_id),
            &item_value,
            &now_text,
        )?;
        fault::trigger("tx.after_authority_writes_before_commit");
        db::map_db("transaction commit", tx.commit())?;
        Ok(item_value)
    })();
    match result {
        Ok(_) => {
            drop(staged_files);
            Ok(())
        }
        Err(error) => {
            let transient = error.code == ErrorCode::Internal;
            drop(staged_files);
            if transient {
                Err(ItemFailure::Transient(error))
            } else {
                Err(ItemFailure::Deterministic(error))
            }
        }
    }
}

fn load_import_job_result_items(
    conn: &Connection,
    job_id: &str,
) -> Result<Vec<ImportCommitItemResult>, ApiError> {
    let mut statement = db::map_db(
        "import job result items prepare",
        conn.prepare(
            "SELECT item_index, result_json FROM job_items
             WHERE job_id = ?1 ORDER BY item_index ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![job_id], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = db::map_db("import job result items query", rows)?;
    drop(statement);
    let mut items = Vec::with_capacity(rows.len());
    for (index, result_json) in rows {
        let result_json = result_json
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "job item result is missing"))?;
        let item: ImportCommitItemResult = serde_json::from_str(&result_json)
            .map_err(|error| db::internal_error("job item result decode", error))?;
        if item.index as i64 != index {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "job item index mismatch",
            ));
        }
        items.push(item);
    }
    Ok(items)
}

fn encode_import_job_result(
    conn: &Connection,
    job_id: &str,
    draft_id: &str,
) -> Result<Value, ApiError> {
    let items = load_import_job_result_items(conn, job_id)?;
    let success_count = items.iter().filter(|item| item.ok).count() as u32;
    let failure_count = (items.len() as u32).saturating_sub(success_count);
    let job_result = ImportCommitJobResult {
        draft_id: draft_id.to_string(),
        items,
        success_count,
        failure_count,
    };
    serde_json::to_value(JobResult::ImportCommit(job_result))
        .map_err(|error| db::internal_error("job result encode", error))
}

fn load_job_draft_id(conn: &Connection, job_id: &str) -> Result<String, ApiError> {
    let payload_json: Option<String> = db::map_db(
        "import job payload read",
        conn.query_row(
            "SELECT payload_json FROM jobs WHERE job_id = ?1",
            params![job_id],
            |row| row.get(0),
        )
        .optional(),
    )?;
    let Some(payload_json) = payload_json else {
        return Ok(String::new());
    };
    let payload: Value = serde_json::from_str(&payload_json).unwrap_or(Value::Null);
    Ok(payload
        .get("draft_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string())
}

/// Closes pending import items as failed (`job_cancelled`) and builds the
/// terminal summary from the persisted item results, preserving committed
/// items and their assets.
pub(crate) fn finalize_cancelled_import_job_tx(
    conn: &Connection,
    job_id: &str,
    now_text: &str,
) -> Result<Value, ApiError> {
    let cancel_error = jobs::job_failed_error(job_id, "job_cancelled");
    jobs::fail_pending_items_quiet(conn, job_id, now_text, |index, payload| {
        let source = payload
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let item = ImportCommitItemResult {
            index,
            source,
            ok: false,
            asset_id: None,
            version_id: None,
            error: Some(cancel_error.clone()),
        };
        serde_json::to_value(&item).map_err(|error| db::internal_error("job item encode", error))
    })?;
    let draft_id = load_job_draft_id(conn, job_id)?;
    encode_import_job_result(conn, job_id, &draft_id)
}

impl JobRunner for ImportCommitRunner {
    fn kind(&self) -> &'static str {
        "import_commit"
    }

    fn run(&self, state: &CoreState, job: &ClaimedJob) -> Result<Value, ApiError> {
        let draft = load_runner_draft(state, job)?;
        let completed = {
            let conn = state.db.lock();
            jobs::completed_items(&conn, &job.job_id)?
        };
        for failure in &draft.precheck_failures {
            if completed.contains_key(&failure.index) {
                continue;
            }
            record_failure(
                state,
                &job.job_id,
                &draft,
                failure.index,
                &failure.source,
                failure.error.clone(),
            )?;
        }
        for record in &draft.items {
            if completed.contains_key(&record.index) {
                continue;
            }
            if jobs::is_cancel_requested(state, &job.job_id) {
                return Err(jobs::job_cancelled_error(&job.job_id));
            }
            match commit_item(state, job, &draft, record) {
                Ok(()) => {}
                Err(ItemFailure::Deterministic(error)) => {
                    record_item_failure(state, &job.job_id, &draft, record, error)?;
                }
                Err(ItemFailure::Transient(error)) => return Err(error),
            }
        }
        let conn = state.db.lock();
        encode_import_job_result(&conn, &job.job_id, &draft.draft_id)
    }
}

/// Purges expired open drafts and committed drafts whose job reached a
/// terminal state, together with their draft preview rows, inside the
/// caller's transaction; returns relative preview paths to delete after
/// commit. Committed drafts stay available while their job is queued,
/// running or being recovered.
pub(crate) fn purge_expired_drafts_tx(
    conn: &Connection,
    now: i64,
    now_text: &str,
) -> Result<Vec<String>, ApiError> {
    let expired_ids: Vec<String> = {
        let mut statement = db::map_db(
            "expired draft select prepare",
            conn.prepare(
                "SELECT draft_id FROM import_drafts
                 WHERE (status = 'open'
                        AND (expires_epoch <= ?1 OR expires_at <= ?2))
                    OR (status = 'committed'
                        AND committed_job_id IS NOT NULL
                        AND EXISTS (
                            SELECT 1 FROM jobs j
                            WHERE j.job_id = import_drafts.committed_job_id
                              AND j.status IN ('succeeded', 'partial', 'failed', 'cancelled')
                        ))
                 ORDER BY draft_id",
            ),
        )?;
        let rows = statement
            .query_map(params![now, now_text], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        db::map_db("expired draft select", rows)?
    };
    let mut paths = Vec::new();
    for draft_id in expired_ids {
        let mut statement = db::map_db(
            "expired draft preview select prepare",
            conn.prepare("SELECT relative_path FROM draft_previews WHERE draft_id = ?1"),
        )?;
        let rows = statement
            .query_map(params![draft_id], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        paths.extend(db::map_db("expired draft preview select", rows)?);
        db::map_db(
            "expired draft preview delete",
            conn.execute(
                "DELETE FROM draft_previews WHERE draft_id = ?1",
                params![draft_id],
            ),
        )?;
        db::map_db(
            "expired draft delete",
            conn.execute(
                "DELETE FROM import_drafts WHERE draft_id = ?1",
                params![draft_id],
            ),
        )?;
    }
    Ok(paths)
}

/// Removes files belonging to expired/committed draft previews from disk.
pub fn remove_draft_preview_files(library_root: &Path, relative_paths: &[String]) {
    for relative_path in relative_paths {
        if relative_path.starts_with("derived/previews/") && !relative_path.contains("..") {
            let _ = fs::remove_file(library_root.join(relative_path));
        }
    }
}
