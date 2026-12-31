//! `assets.import.plan`: per-item validation and draft creation.

use std::sync::Arc;

use rusqlite::params;
use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetClass, BatchStatus, ErrorCode, FileRefView, FileRole, FrameStructureMode,
    FrameStructureSpec, IDEMPOTENCY_RETENTION_SECONDS, ImportDraftItem, ImportPlanItemResult,
    ImportPlanResult, ImportWarning, MAX_BATCH_ITEMS, MAX_PREVIEW_COLUMNS, MIN_PREVIEW_COLUMNS,
    Placement, PreviewBackground,
};

use super::draft::{
    DRAFT_RETENTION_SECONDS, DraftExtraFileRecord, DraftFileData, DraftItemRecord, DraftOwnerInfo,
    DraftPlan, DraftPrecheckFailureRecord, ValidatedFileSpec, basename_or_default,
    draft_file_pixels, draft_file_refs, validate_file_specs, with_file_context,
};
use super::params::{
    RawImportPlanParams, RawManifestItem, SourceContext, not_found, parse_import_metadata,
};
use super::preview::{
    DraftPreviewBuild, DraftPreviewOptions, PlanItemOutcome, build_draft_previews,
    remove_preview_files,
};
use crate::metadata::TagNormalizer;
use crate::preview::{PreviewFileInfo, PreviewFilePixels};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{format_epoch, now_epoch, now_rfc3339};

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
        Some(raw) => match crate::assets::placement::parse_placement_value(raw) {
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
        && !crate::assets::placement::placement_within_target(&placement.path, &target.path)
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
    if !crate::assets::placement::is_root(&placement.path) {
        let conflict = {
            let conn = state.db.lock();
            crate::assets::placement::find_active_placement_owner(&conn, &placement.path, None)?
        };
        if let Some(owner) = conflict {
            return Ok(fail(crate::assets::placement::placement_conflict_error(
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
    let (primary_bytes, primary_sha, primary_size) =
        match crate::preview::media::read_source_bytes(&source_path) {
            Ok(value) => value,
            Err(error) => return Ok(fail(error)),
        };
    let primary_mime = crate::content::mime_for_path_and_bytes(&item.source, &primary_bytes);
    if !crate::content::is_still_image_mime(&primary_mime) {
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
    let pixels = match crate::preview::media::decode_still_image_bytes_cached(
        &primary_sha,
        &primary_mime,
        &primary_bytes,
    ) {
        Ok(pixels) => pixels,
        Err(error) => return Ok(fail(error)),
    };
    let decoded = crate::preview::media::DecodedSource {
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
        let decoded = match crate::preview::media::read_and_decode_source(&file_path) {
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
    let file_infos: Vec<crate::assets::frames::SourceFileInfo> = files
        .iter()
        .map(|file| crate::assets::frames::SourceFileInfo {
            role: file.role,
            ordinal: file.ordinal,
            width: file.decoded.pixels.width,
            height: file.decoded.pixels.height,
        })
        .collect();
    let normalized =
        match crate::assets::frames::normalize_frame_structure_with_files(&frame_spec, &file_infos)
        {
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
            mime: file.decoded.pixels.mime.clone(),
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
        mime: primary_mime.clone(),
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
        let (bytes, sha256, size_bytes) = match crate::preview::media::read_source_bytes(&file_path)
        {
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
        let pixels = if crate::content::is_still_image_mime(&mime) {
            if model_package
                && let Err(error) = texture_budget.reserve_source_bytes(bytes.len() as u64)
            {
                return fail(with_file_context(
                    error,
                    &spec.source,
                    spec.role,
                    spec.ordinal,
                ));
            }
            match crate::preview::media::decode_still_image_bytes(&mime, &bytes) {
                Ok(pixels) => {
                    if model_package
                        && let Err(error) =
                            texture_budget.reserve_dimensions(pixels.width, pixels.height)
                    {
                        return fail(with_file_context(
                            error,
                            &spec.source,
                            spec.role,
                            spec.ordinal,
                        ));
                    }
                    Some(pixels)
                }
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
    let raw: RawImportPlanParams = crate::process::params::deserialize(values)?;
    if raw.manifest.items.is_empty() {
        return Err(
            crate::process::params::invalid_params("manifest items must not be empty")
                .with_detail("field", "items")
                .with_detail("reason", "empty_batch"),
        );
    }
    if raw.manifest.items.len() > MAX_BATCH_ITEMS {
        return Err(
            crate::process::params::invalid_params("manifest exceeds maximum item count")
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
            return Err(crate::process::params::invalid_params(
                "exactly one of root_id or upload_id is required",
            )
            .with_detail("field", "root_id")
            .with_detail("reason", "missing_field"));
        }
    };
    let preview_options = match &raw.preview_options {
        Some(options) => {
            if let Some(columns) = options.columns
                && !(MIN_PREVIEW_COLUMNS..=MAX_PREVIEW_COLUMNS).contains(&columns)
            {
                return Err(crate::process::params::invalid_params(
                    "columns must be between 1 and 16",
                )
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
    let hash = crate::storage::store::params_hash(values);

    let source_context = {
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        if let Some(key) = idempotency_key
            && let Some(replayed) =
                crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
        {
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            return Ok((replayed, false));
        }
        let context = match &upload_id {
            Some(upload_id) => {
                let resolved = crate::import::upload::resolve_for_use(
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
                let root = crate::import::roots::find_root(&tx, &root_id)?.ok_or_else(not_found)?;
                SourceContext::root(root_id.clone(), root.path)
            }
        };
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        context
    };

    let draft_id = uuid::Uuid::new_v4().to_string();
    let expires_epoch = now + DRAFT_RETENTION_SECONDS;
    let expires_at = format_epoch(expires_epoch);
    let owner = DraftOwnerInfo::from_auth(auth);

    let tag_normalizer = {
        let conn = state.db.lock();
        crate::metadata::controlled_terms::load_normalizer(&conn)?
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
    .map_err(|error| crate::storage::db::internal_error("draft plan encode", error))?;
    let result = ImportPlanResult {
        draft_id: draft_id.clone(),
        expires_at: expires_at.clone(),
        items: results,
        success_count,
        failure_count,
        status,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;

    let mut cleanup_on_replay = false;
    let transaction_result: Result<(), ApiError> = (|| {
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        if let Some(key) = idempotency_key
            && let Some(replayed) =
                crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
        {
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            // The concurrently created draft must not persist; files are
            // cleaned after releasing the lock.
            cleanup_on_replay = true;
            let _ = replayed;
            return Err(ApiError::new(ErrorCode::Internal, "__replayed__"));
        }
        crate::storage::db::map_db(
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
            crate::storage::db::map_db(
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
        crate::storage::store::insert_audit(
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
                        "background": crate::preview::background_as_str(preview_options.background),
                        "columns": preview_options.columns,
                        "render_previews": preview_options.render_previews,
                    },
                    "success_count": success_count,
                    "failure_count": failure_count,
                }),
            ),
        )
        .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
        if let Some(key) = idempotency_key {
            crate::storage::store::record_idempotency(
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
        crate::process::fault::trigger("tx.after_authority_writes_before_commit");
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        Ok(())
    })();
    if cleanup_on_replay {
        remove_preview_files(state.library.root(), &pending_preview_ids);
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        if let Some(key) = idempotency_key {
            let replayed =
                crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?;
            crate::storage::db::map_db("transaction commit", tx.commit())?;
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
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok((value, true))
}
