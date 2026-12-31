//! Import draft records, file-spec validation, draft ownership and expiry purge.

use std::fs;
use std::path::Path;

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use shiori_api::{
    ActorKind, ActorRef, ApiError, AssetClass, ErrorCode, FieldSource, FieldSourceKind,
    FileRefView, FileRole, FileSpec, FrameMapView, FrameStructureSummary, MetadataFields,
    Placement, SequenceView, TechnicalFacts,
};

use crate::preview::{PreviewFileInfo, PreviewFilePixels};
use crate::process::dispatch::AuthContext;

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

pub(super) fn default_placement() -> Placement {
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

pub(super) struct DraftFileData {
    pub(super) role: FileRole,
    pub(super) ordinal: u32,
    pub(super) source: String,
    pub(super) name: String,
    pub(super) decoded: crate::preview::media::DecodedSource,
    pub(super) technical_facts: TechnicalFacts,
}

pub(super) fn draft_file_pixels(files: &[DraftFileData]) -> Vec<PreviewFilePixels> {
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

pub(super) fn draft_file_refs(files: &[DraftFileData]) -> Vec<FileRefView> {
    files
        .iter()
        .map(|file| FileRefView {
            role: file.role,
            ordinal: file.ordinal,
            name: file.name.clone(),
            mime: file.technical_facts.mime.clone(),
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
        .map_err(|error| crate::storage::db::internal_error("draft plan decode", error))?;
    plan.items
        .into_iter()
        .find(|item| item.index == item_index)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))
}

#[derive(Debug, Clone)]
pub(super) struct DraftOwnerInfo {
    pub(super) owner_kind: String,
    pub(super) owner_session_id: Option<String>,
    pub(super) principal_kind: String,
    pub(super) principal_id: String,
    pub(super) adapter: Option<String>,
}

impl DraftOwnerInfo {
    pub(super) fn from_auth(auth: &AuthContext) -> Self {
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

    pub(super) fn actor_ref(&self) -> ActorRef {
        ActorRef {
            kind: match self.principal_kind.as_str() {
                "ai" => ActorKind::Ai,
                _ => ActorKind::Human,
            },
            principal_id: Some(self.principal_id.clone()),
            session_id: self.owner_session_id.clone(),
        }
    }

    pub(super) fn field_source(&self, written_at: &str) -> FieldSource {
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

pub(super) fn draft_visible_to(
    auth: &AuthContext,
    owner_kind: &str,
    owner_session_id: Option<&str>,
) -> bool {
    if auth.is_admin() {
        owner_kind == "admin"
    } else if let Some(session) = auth.session() {
        owner_kind == "session" && owner_session_id == Some(session.session_id.as_str())
    } else {
        false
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
        let mut statement = crate::storage::db::map_db(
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
        crate::storage::db::map_db("expired draft select", rows)?
    };
    let mut paths = Vec::new();
    for draft_id in expired_ids {
        let mut statement = crate::storage::db::map_db(
            "expired draft preview select prepare",
            conn.prepare("SELECT relative_path FROM draft_previews WHERE draft_id = ?1"),
        )?;
        let rows = statement
            .query_map(params![draft_id], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        paths.extend(crate::storage::db::map_db(
            "expired draft preview select",
            rows,
        )?);
        crate::storage::db::map_db(
            "expired draft preview delete",
            conn.execute(
                "DELETE FROM draft_previews WHERE draft_id = ?1",
                params![draft_id],
            ),
        )?;
        crate::storage::db::map_db(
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
