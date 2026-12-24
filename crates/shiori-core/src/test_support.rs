//! Test and pre-import fixture helpers.
//!
//! Integration tests seed temporary libraries through the same storage helpers
//! used by import commit. Debug builds provide the real implementations;
//! release builds keep the same public API as inert stubs that return a
//! disabled error or do nothing, and never touch databases or authority state.

use std::path::Path;

use shiori_api::{ApiError, AssetClass, FrameStructureSpec, MetadataFields};

#[cfg(debug_assertions)]
use shiori_api::{
    ActorKind, ActorRef, ErrorCode, FieldSource, FieldSourceKind, FileRefView, FileRole,
};

#[cfg(debug_assertions)]
use crate::assets;
#[cfg(debug_assertions)]
use crate::blob;
#[cfg(debug_assertions)]
use crate::db;
#[cfg(debug_assertions)]
use crate::frames;
#[cfg(debug_assertions)]
use crate::library::Library;
#[cfg(debug_assertions)]
use crate::store;
#[cfg(debug_assertions)]
use crate::time::now_rfc3339;

pub struct SeedAssetSpec<'a> {
    pub source_path: &'a Path,
    pub source_name: &'a str,
    pub frame_structure: &'a FrameStructureSpec,
    pub metadata: &'a MetadataFields,
}

#[derive(Debug, Clone)]
pub struct SeedAssetResult {
    pub asset_id: String,
    pub version_id: String,
    pub blob_sha256: String,
    pub source_width: u32,
    pub source_height: u32,
}

#[cfg(not(debug_assertions))]
fn disabled() -> ApiError {
    ApiError::new(
        shiori_api::ErrorCode::Internal,
        "test support is unavailable in release builds",
    )
}

pub fn seed_imported_asset(
    library_dir: &Path,
    spec: &SeedAssetSpec<'_>,
) -> Result<SeedAssetResult, ApiError> {
    #[cfg(not(debug_assertions))]
    {
        let _ = (library_dir, spec);
        Err(disabled())
    }
    #[cfg(debug_assertions)]
    {
        let (library, database) = Library::open_or_init(library_dir).map_err(|error| {
            ApiError::new(
                ErrorCode::Internal,
                format!("failed to open library for fixture: {error}"),
            )
        })?;
        let staged = blob::stage_source_file(
            library.root(),
            spec.source_path,
            spec.source_name.to_string(),
        )?;
        let normalized = frames::normalize_frame_structure(
            spec.frame_structure,
            staged.decoded.width,
            staged.decoded.height,
        )?;
        let source_width = staged.decoded.width;
        let source_height = staged.decoded.height;
        let placed = staged.finalize()?;
        let factual = placed.technical_facts.clone();
        let asset_id = uuid::Uuid::new_v4().to_string();
        let version_id = uuid::Uuid::new_v4().to_string();
        let now_text = now_rfc3339();
        let created_by = ActorRef {
            kind: ActorKind::Human,
            principal_id: Some("local-admin".to_string()),
            session_id: None,
        };
        let field_source = FieldSource {
            kind: FieldSourceKind::Import,
            principal_id: None,
            session_id: None,
            adapter: None,
            written_at: now_text.clone(),
            based_on_version_id: None,
            review_status: None,
            reviewed_at: None,
            reviewer_id: None,
            policy: None,
            promotion_batch: None,
        };
        let file_refs = vec![FileRefView {
            role: FileRole::Primary,
            ordinal: 0,
            name: spec.source_name.to_string(),
            mime: "image/png".to_string(),
            blob_sha256: placed.sha256.clone(),
            size_bytes: placed.size_bytes,
            relative_path: None,
            technical_facts: Some(factual.clone()),
        }];
        {
            let mut conn = database.lock();
            let tx = db::map_db("fixture transaction begin", conn.transaction())?;
            assets::insert_initial_asset(
                &tx,
                &asset_id,
                &version_id,
                normalized.asset_class,
                "/",
                spec.metadata,
                &now_text,
                &created_by,
                &file_refs,
                &factual,
                &normalized.frame_map,
                &normalized.sequences,
                normalized.default_sequence.as_deref(),
                &normalized.summary,
                &field_source,
                None,
            )?;
            let resource = format!("asset:{asset_id}");
            let record = store::AuditRecord {
                at: &now_text,
                principal_kind: Some("human"),
                principal_id: Some("local-admin"),
                session_id: None,
                adapter: None,
                request_id: None,
                command: "fixture.seed_import",
                resource: Some(&resource),
                result: "ok",
                error_code: None,
                detail: serde_json::json!({
                    "asset_id": asset_id,
                    "version_id": version_id,
                }),
            };
            store::insert_audit(&tx, &record)
                .map_err(|error| db::internal_error("audit insert", error))?;
            db::map_db("fixture transaction commit", tx.commit())?;
        }
        drop(placed);
        Ok(SeedAssetResult {
            asset_id,
            version_id,
            blob_sha256: factual.sha256,
            source_width,
            source_height,
        })
    }
}

pub fn seed_import_root(
    library_dir: &Path,
    root_path: &Path,
    label: Option<&str>,
) -> Result<String, ApiError> {
    #[cfg(not(debug_assertions))]
    {
        let _ = (library_dir, root_path, label);
        Err(disabled())
    }
    #[cfg(debug_assertions)]
    {
        let (_library, database) = Library::open_or_init(library_dir).map_err(|error| {
            ApiError::new(
                ErrorCode::Internal,
                format!("failed to open library for fixture: {error}"),
            )
        })?;
        let canonical = std::fs::canonicalize(root_path)
            .map_err(|_| ApiError::new(ErrorCode::InvalidRequest, "bad fixture root"))?;
        let root_id = uuid::Uuid::new_v4().to_string();
        let now_text = now_rfc3339();
        let mut conn = database.lock();
        let tx = db::map_db("fixture transaction begin", conn.transaction())?;
        db::map_db(
            "fixture import root insert",
            tx.execute(
                "INSERT INTO import_roots(root_id, path, label, added_at) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![
                    root_id,
                    canonical.to_string_lossy().into_owned(),
                    label,
                    now_text
                ],
            ),
        )?;
        db::map_db("fixture transaction commit", tx.commit())?;
        Ok(root_id)
    }
}

#[allow(dead_code)]
pub fn asset_class_str(class: AssetClass) -> &'static str {
    match class {
        AssetClass::StaticImage => "static_image",
        AssetClass::FrameSequence => "frame_sequence",
        AssetClass::Document => "document",
        AssetClass::TimedMedia => "timed_media",
        AssetClass::Model => "model",
        AssetClass::Bundle => "bundle",
        AssetClass::Opaque => "opaque",
    }
}

/// Test hook: register the lossless-crop preview processor in-process.
/// Not exposed as a normal product configuration. No-op in release builds.
#[doc(hidden)]
pub fn register_test_lossless_crop_processor() {
    #[cfg(debug_assertions)]
    crate::processor::register_processor(std::sync::Arc::new(
        crate::processor::LosslessCropPreviewProcessor,
    ));
}

/// Test hook: select a preview processor implementation in-process.
/// No-op in release builds.
#[doc(hidden)]
pub fn select_preview_processor_for_tests(selection: Option<&str>) {
    #[cfg(debug_assertions)]
    crate::processor::set_selected_processor_for_tests(selection);
    #[cfg(not(debug_assertions))]
    let _ = selection;
}
