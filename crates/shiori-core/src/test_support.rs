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
    TechnicalFacts,
};

#[cfg(debug_assertions)]
use crate::assets;
#[cfg(debug_assertions)]
use crate::library::Library;
#[cfg(debug_assertions)]
use crate::samples::{self, SampleCode};
#[cfg(debug_assertions)]
use crate::storage::time::now_rfc3339;

/// Historical schema versions used by the phase 7 upgrade fixtures.
pub const HISTORICAL_MVP_SCHEMA_VERSION: u32 = 4;
pub const HISTORICAL_V1_SCHEMA_VERSION: u32 = 14;

/// One asset seeded into a historical-schema library.
#[derive(Debug, Clone)]
pub struct HistoricalSeedAsset {
    pub code: String,
    pub asset_id: String,
    pub version_id: String,
    pub blob_sha256: String,
    pub title: String,
    pub placement: String,
    pub frame_keys: Vec<String>,
    pub default_sequence: Option<String>,
}

/// A complete historical sample library written to disk before the current
/// Core migrates it.
#[derive(Debug, Clone)]
pub struct HistoricalLibrary {
    pub library_id: String,
    pub schema_version: u32,
    pub created_at: String,
    pub old_job_id: String,
    pub assets: Vec<HistoricalSeedAsset>,
}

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
        let staged = crate::storage::blob::stage_source_file(
            library.root(),
            spec.source_path,
            spec.source_name.to_string(),
        )?;
        let normalized = crate::assets::frames::normalize_frame_structure(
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
            let tx = crate::storage::db::map_db("fixture transaction begin", conn.transaction())?;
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
            let record = crate::storage::store::AuditRecord {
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
            crate::storage::store::insert_audit(&tx, &record)
                .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
            crate::storage::db::map_db("fixture transaction commit", tx.commit())?;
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
        let tx = crate::storage::db::map_db("fixture transaction begin", conn.transaction())?;
        crate::storage::db::map_db(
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
        crate::storage::db::map_db("fixture transaction commit", tx.commit())?;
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
    crate::preview::processor::register_processor(std::sync::Arc::new(
        crate::preview::processor::LosslessCropPreviewProcessor,
    ));
}

/// Test hook: select a preview processor implementation in-process.
/// No-op in release builds.
#[doc(hidden)]
pub fn select_preview_processor_for_tests(selection: Option<&str>) {
    #[cfg(debug_assertions)]
    crate::preview::processor::set_selected_processor_for_tests(selection);
    #[cfg(not(debug_assertions))]
    let _ = selection;
}

/// Test-only: writes a legacy library at `schema_version` (4 for MVP, 14 for
/// v1) with legal sample assets, blobs, metadata, search rows, outbox work and
/// an old job record. The current Core must migrate it through the normal
/// backup-and-migrate startup path. Release builds return a disabled error.
pub fn create_historical_library(
    library_dir: &Path,
    schema_version: u32,
) -> Result<HistoricalLibrary, ApiError> {
    #[cfg(not(debug_assertions))]
    {
        let _ = (library_dir, schema_version);
        Err(disabled())
    }
    #[cfg(debug_assertions)]
    create_historical_library_impl(library_dir, schema_version)
}

#[cfg(debug_assertions)]
fn historical_metadata(code: SampleCode) -> MetadataFields {
    let shared_summary = match code {
        SampleCode::A => "灰白能量从下向上展开的序列",
        SampleCode::D => "向上爆发静态图",
        _ => "历史样本",
    };
    let shared_description = match code {
        SampleCode::A => "向上爆发系列，灰白能量从底部向上展开。",
        SampleCode::D => "同名静态图，图案从下向上展开，全部不透明。",
        _ => "历史样本描述",
    };
    MetadataFields {
        title: Some(samples::SAMPLE_TITLE.to_string()),
        summary: Some(shared_summary.to_string()),
        description: Some(shared_description.to_string()),
        category: Some("特效".to_string()),
        series: Some("series-r7".to_string()),
        tags: vec![
            "向上爆发".to_string(),
            "灰白".to_string(),
            "爆发".to_string(),
        ],
        ..MetadataFields::default()
    }
}

#[cfg(debug_assertions)]
fn historical_asset_identity(code: SampleCode) -> (String, String, String) {
    let suffix = match code {
        SampleCode::A => "a",
        SampleCode::D => "d",
        _ => "x",
    };
    (
        format!("10000000-0000-4000-8000-00000000000{suffix}"),
        format!("20000000-0000-4000-8000-00000000000{suffix}"),
        format!("/legacy/{}", code.as_str()),
    )
}

#[cfg(debug_assertions)]
fn seed_historical_asset(
    conn: &rusqlite::Connection,
    library_dir: &Path,
    schema_version: u32,
    code: SampleCode,
    created_at: &str,
) -> Result<HistoricalSeedAsset, ApiError> {
    let (asset_id, version_id, placement) = historical_asset_identity(code);
    let png = samples::source_png(code).map_err(|error| {
        ApiError::new(
            ErrorCode::Internal,
            format!("failed to encode historical sample: {error}"),
        )
    })?;
    let (width, height) = match code {
        SampleCode::D => (samples::STATIC_WIDTH, samples::STATIC_HEIGHT),
        _ => (samples::ATLAS_WIDTH, samples::ATLAS_HEIGHT),
    };
    let rgba = samples::source_rgba(code);
    let transparent_pixels = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[3] == 0)
        .count() as u64;
    let total_pixels = u64::from(width) * u64::from(height);
    let sha256 = crate::process::auth::sha256_hex(&png);
    let blob_path = crate::storage::blob::blob_path(library_dir, &sha256);
    if let Some(parent) = blob_path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            ApiError::new(
                ErrorCode::Internal,
                format!("failed to create historical blob directory: {error}"),
            )
        })?;
    }
    std::fs::write(&blob_path, &png).map_err(|error| {
        ApiError::new(
            ErrorCode::Internal,
            format!("failed to write historical blob: {error}"),
        )
    })?;
    let facts = TechnicalFacts {
        mime: "image/png".to_string(),
        size_bytes: png.len() as u64,
        sha256: sha256.clone(),
        source_width: width,
        source_height: height,
        has_alpha_channel: true,
        total_pixel_count: total_pixels,
        transparent_pixel_count: transparent_pixels,
        is_fully_opaque: transparent_pixels == 0,
    };
    let facts_json = serde_json::to_string(&facts)
        .map_err(|error| crate::storage::db::internal_error("historical facts encode", error))?;
    let spec = samples::sample_frame_structure(code);
    let normalized = crate::assets::frames::normalize_frame_structure(&spec, width, height)?;
    let frame_map_json = serde_json::to_string(&normalized.frame_map).map_err(|error| {
        crate::storage::db::internal_error("historical frame map encode", error)
    })?;
    let sequences_json = serde_json::to_string(&normalized.sequences).map_err(|error| {
        crate::storage::db::internal_error("historical sequences encode", error)
    })?;
    let summary_json = serde_json::to_string(&normalized.summary)
        .map_err(|error| crate::storage::db::internal_error("historical summary encode", error))?;
    let metadata = historical_metadata(code);
    let created_by = ActorRef {
        kind: ActorKind::Human,
        principal_id: Some("local-admin".to_string()),
        session_id: None,
    };
    let created_by_json = serde_json::to_string(&created_by)
        .map_err(|error| crate::storage::db::internal_error("historical actor encode", error))?;
    let source = FieldSource {
        kind: FieldSourceKind::Import,
        principal_id: None,
        session_id: None,
        adapter: None,
        written_at: created_at.to_string(),
        based_on_version_id: None,
        review_status: None,
        reviewed_at: None,
        reviewer_id: None,
        policy: None,
        promotion_batch: None,
    };
    let source_json = serde_json::to_string(&source)
        .map_err(|error| crate::storage::db::internal_error("historical source encode", error))?;
    let scenes_a_json = serde_json::to_string(&metadata.applicable_scenes)
        .map_err(|error| crate::storage::db::internal_error("historical scenes encode", error))?;
    let scenes_b_json = serde_json::to_string(&metadata.avoid_scenes)
        .map_err(|error| crate::storage::db::internal_error("historical scenes encode", error))?;
    let tags_json = serde_json::to_string(&metadata.tags)
        .map_err(|error| crate::storage::db::internal_error("historical tags encode", error))?;
    let class_text = assets::asset_class_as_str(normalized.asset_class);
    if schema_version >= 12 {
        conn.execute(
            "INSERT INTO assets(
                asset_id, asset_class, lifecycle, placement_path, current_version_id,
                metadata_revision, title, summary, description, category, series,
                applicable_scenes_json, avoid_scenes_json, notes, tags_json,
                created_at, updated_at, trashed_at, purge_after, purge_after_epoch,
                created_by_json, trashed_at_epoch
             ) VALUES (?1, ?2, 'active', ?3, ?4, 1, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13,
                       ?14, ?14, NULL, NULL, NULL, ?15, NULL)",
            rusqlite::params![
                asset_id,
                class_text,
                placement,
                version_id,
                metadata.title,
                metadata.summary,
                metadata.description,
                metadata.category,
                metadata.series,
                scenes_a_json,
                scenes_b_json,
                metadata.notes,
                tags_json,
                created_at,
                created_by_json,
            ],
        )
        .map_err(|error| crate::storage::db::internal_error("historical asset insert", error))?;
    } else {
        conn.execute(
            "INSERT INTO assets(
                asset_id, asset_class, lifecycle, placement_path, current_version_id,
                metadata_revision, title, summary, description, category, series,
                applicable_scenes_json, avoid_scenes_json, notes, tags_json,
                created_at, updated_at, trashed_at, purge_after, purge_after_epoch,
                created_by_json
             ) VALUES (?1, ?2, 'active', ?3, ?4, 1, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13,
                       ?14, ?14, NULL, NULL, NULL, ?15)",
            rusqlite::params![
                asset_id,
                class_text,
                placement,
                version_id,
                metadata.title,
                metadata.summary,
                metadata.description,
                metadata.category,
                metadata.series,
                scenes_a_json,
                scenes_b_json,
                metadata.notes,
                tags_json,
                created_at,
                created_by_json,
            ],
        )
        .map_err(|error| crate::storage::db::internal_error("historical asset insert", error))?;
    }
    conn.execute(
        "INSERT INTO asset_versions(
            version_id, asset_id, version_number, origin, created_at, created_by_json,
            technical_facts_json, frame_map_json, sequences_json, default_sequence,
            frame_structure_summary_json
         ) VALUES (?1, ?2, 1, 'import', ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        rusqlite::params![
            version_id,
            asset_id,
            created_at,
            created_by_json,
            facts_json,
            frame_map_json,
            sequences_json,
            normalized.default_sequence,
            summary_json,
        ],
    )
    .map_err(|error| crate::storage::db::internal_error("historical version insert", error))?;
    if schema_version >= 7 {
        conn.execute(
            "INSERT INTO version_file_refs(
                version_id, role, ordinal, position, name, mime, blob_sha256, size_bytes,
                technical_facts_json
             ) VALUES (?1, 'primary', 0, 0, ?2, 'image/png', ?3, ?4, ?5)",
            rusqlite::params![
                version_id,
                samples::SAMPLE_FILENAME,
                sha256,
                png.len() as i64,
                facts_json,
            ],
        )
    } else {
        conn.execute(
            "INSERT INTO version_file_refs(
                version_id, role, ordinal, name, mime, blob_sha256, size_bytes
             ) VALUES (?1, 'primary', 0, ?2, 'image/png', ?3, ?4)",
            rusqlite::params![
                version_id,
                samples::SAMPLE_FILENAME,
                sha256,
                png.len() as i64
            ],
        )
    }
    .map_err(|error| crate::storage::db::internal_error("historical file ref insert", error))?;
    conn.execute(
        "INSERT INTO blobs(sha256, size_bytes, created_at, verified_at)
         VALUES (?1, ?2, ?3, ?3)
         ON CONFLICT(sha256) DO NOTHING",
        rusqlite::params![sha256, png.len() as i64, created_at],
    )
    .map_err(|error| crate::storage::db::internal_error("historical blob insert", error))?;
    for field in crate::metadata::METADATA_FIELD_ORDER {
        if crate::metadata::field_value_json(&metadata, field).is_some() {
            conn.execute(
                "INSERT INTO metadata_field_sources(asset_id, field, source_json)
                 VALUES (?1, ?2, ?3)",
                rusqlite::params![asset_id, field, source_json],
            )
            .map_err(|error| {
                crate::storage::db::internal_error("historical field source insert", error)
            })?;
        }
    }
    let changes = crate::metadata::initial_history_changes(&metadata);
    let changes_json = serde_json::to_string(&changes)
        .map_err(|error| crate::storage::db::internal_error("historical changes encode", error))?;
    conn.execute(
        "INSERT INTO metadata_history(asset_id, revision, at, source_json, changes_json)
         VALUES (?1, 1, ?2, ?3, ?4)",
        rusqlite::params![asset_id, created_at, source_json, changes_json],
    )
    .map_err(|error| crate::storage::db::internal_error("historical history insert", error))?;
    conn.execute(
        "INSERT INTO search_documents(
            asset_id, version_id, metadata_revision, filename, title, summary,
            description, tags_json, aliases_json, indexed_at
         ) VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6, ?7, '[]', ?8)",
        rusqlite::params![
            asset_id,
            version_id,
            samples::SAMPLE_FILENAME,
            metadata.title.clone().unwrap_or_default(),
            metadata.summary.clone().unwrap_or_default(),
            metadata.description.clone().unwrap_or_default(),
            tags_json,
            created_at,
        ],
    )
    .map_err(|error| {
        crate::storage::db::internal_error("historical search document insert", error)
    })?;
    for kind in ["derived.version_stats", "derived.preview"] {
        let payload = serde_json::json!({
            "asset_id": asset_id,
            "version_id": version_id,
        })
        .to_string();
        conn.execute(
            "INSERT INTO outbox(kind, payload_json, created_at) VALUES (?1, ?2, ?3)",
            rusqlite::params![kind, payload, created_at],
        )
        .map_err(|error| crate::storage::db::internal_error("historical outbox insert", error))?;
    }
    Ok(HistoricalSeedAsset {
        code: code.as_str().to_string(),
        asset_id,
        version_id,
        blob_sha256: sha256,
        title: metadata.title.unwrap_or_default(),
        placement,
        frame_keys: normalized
            .frame_map
            .frames
            .iter()
            .map(|frame| frame.key.clone())
            .collect(),
        default_sequence: normalized.default_sequence,
    })
}

#[cfg(debug_assertions)]
fn seed_historical_job(
    conn: &rusqlite::Connection,
    schema_version: u32,
    asset: &HistoricalSeedAsset,
    created_at: &str,
) -> Result<String, ApiError> {
    let (job_id, kind, progress, payload, result) = match schema_version {
        HISTORICAL_MVP_SCHEMA_VERSION => (
            "historical-mvp-job-0001".to_string(),
            "import_commit",
            (2i64, 2i64),
            serde_json::json!({ "draft_id": "historical-mvp-draft" }),
            serde_json::json!({
                "import_commit": {
                    "draft_id": "historical-mvp-draft",
                    "items": [],
                    "success_count": 0,
                    "failure_count": 0,
                }
            }),
        ),
        _ => (
            "historical-v1-job-0001".to_string(),
            "analysis_batch",
            (1i64, 1i64),
            serde_json::json!({ "task_kind": "semantic_analysis" }),
            serde_json::json!({
                "analysis_batch": {
                    "task_kind": "semantic_analysis",
                    "counts": {
                        "total": 1,
                        "succeeded": 1,
                        "failed": 0,
                        "waiting": 0,
                        "reused": 0,
                    },
                    "items": [{
                        "asset_id": asset.asset_id,
                        "version_id": asset.version_id,
                        "status": "succeeded",
                    }],
                    "items_truncated": false,
                }
            }),
        ),
    };
    conn.execute(
        "INSERT INTO jobs(
            job_id, kind, status, owner_kind, owner_session_id, library_visible,
            progress_completed, progress_total, result_json, error_json, attempts,
            payload_json, created_at, started_at, finished_at, updated_at
         ) VALUES (?1, ?2, 'succeeded', 'admin', NULL, 1, ?3, ?4, ?5, NULL, 1, ?6, ?7, ?7, ?7, ?7)",
        rusqlite::params![
            job_id,
            kind,
            progress.0,
            progress.1,
            result.to_string(),
            payload.to_string(),
            created_at,
        ],
    )
    .map_err(|error| crate::storage::db::internal_error("historical job insert", error))?;
    Ok(job_id)
}

#[cfg(debug_assertions)]
fn create_historical_library_impl(
    library_dir: &Path,
    schema_version: u32,
) -> Result<HistoricalLibrary, ApiError> {
    if schema_version != HISTORICAL_MVP_SCHEMA_VERSION
        && schema_version != HISTORICAL_V1_SCHEMA_VERSION
    {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            format!(
                "unsupported historical schema version {schema_version}; expected {HISTORICAL_MVP_SCHEMA_VERSION} or {HISTORICAL_V1_SCHEMA_VERSION}"
            ),
        ));
    }
    std::fs::create_dir_all(library_dir).map_err(|error| {
        ApiError::new(
            ErrorCode::Internal,
            format!("failed to create historical library directory: {error}"),
        )
    })?;
    let db_path = library_dir.join("catalog.db");
    if db_path.exists() {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "historical library catalog already exists",
        ));
    }
    let mut conn = rusqlite::Connection::open(&db_path).map_err(|error| {
        ApiError::new(
            ErrorCode::Internal,
            format!("failed to open historical catalog: {error}"),
        )
    })?;
    conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))
        .map_err(|error| crate::storage::db::internal_error("historical pragma", error))?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(|error| crate::storage::db::internal_error("historical pragma", error))?;
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|error| crate::storage::db::internal_error("historical pragma", error))?;
    crate::storage::db::apply_migrations_up_to(&mut conn, schema_version).map_err(|error| {
        ApiError::new(
            ErrorCode::Internal,
            format!("failed to build historical schema v{schema_version}: {error}"),
        )
    })?;
    let created_at = "2026-12-17T08:00:00Z".to_string();
    let mut seeded = Vec::new();
    for code in [SampleCode::A, SampleCode::D] {
        seeded.push(seed_historical_asset(
            &conn,
            library_dir,
            schema_version,
            code,
            &created_at,
        )?);
    }
    let old_job_id = seed_historical_job(&conn, schema_version, &seeded[0], &created_at)?;
    drop(conn);
    for sub in ["blobs", "derived", "tmp"] {
        std::fs::create_dir_all(library_dir.join(sub)).map_err(|error| {
            ApiError::new(
                ErrorCode::Internal,
                format!("failed to create historical library subdirectory: {error}"),
            )
        })?;
    }
    let library_id = "30000000-0000-4000-8000-000000000000".to_string();
    let meta = serde_json::json!({
        "library_id": library_id,
        "schema_version": schema_version,
        "created_at": created_at,
    });
    let mut bytes = serde_json::to_vec_pretty(&meta)
        .map_err(|error| crate::storage::db::internal_error("historical meta encode", error))?;
    bytes.push(b'\n');
    std::fs::write(library_dir.join("library.json"), bytes).map_err(|error| {
        ApiError::new(
            ErrorCode::Internal,
            format!("failed to write historical library.json: {error}"),
        )
    })?;
    Ok(HistoricalLibrary {
        library_id,
        schema_version,
        created_at,
        old_job_id,
        assets: seeded,
    })
}
