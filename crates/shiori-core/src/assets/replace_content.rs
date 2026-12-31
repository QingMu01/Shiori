//! `assets.replace_content`: staged upload checks, precheck and new version.

use rusqlite::params;
use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetClass, ErrorCode, FileRefView, FileRole, FileSpec, FrameMapView,
    FrameStructureMode, FrameStructureSpec, FrameStructureSummary, IDEMPOTENCY_RETENTION_SECONDS,
    ImportWarning, LifecycleState, PlannedVersion, ReplaceContentResult, SequenceView,
    TechnicalFacts, VersionOrigin,
};

use super::names::asset_class_as_str;
use super::persist::{ensure_blob_row, insert_version_row};
use super::rows::{VersionRow, load_asset, load_version};
use super::{asset_not_active_error, not_found_error, require_access_asset, stale_version_error};
use crate::assets::frames::NormalizedFrameStructure;
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::blob::PlacedBlob;
use crate::storage::time::{now_epoch, now_rfc3339};

// ---------------------------------------------------------------------------
// assets.replace_content
// ---------------------------------------------------------------------------
pub(crate) fn replace_content(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match replace_content_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

struct ReplacePrecheck {
    current_version_id: String,
    current_version: VersionRow,
    context: crate::import::SourceContext,
}

enum ReplaceStaged {
    Png(crate::storage::blob::StagedBlob),
    Raw(crate::storage::blob::RawStagedBlob),
}

impl ReplaceStaged {
    fn sha256(&self) -> &str {
        match self {
            ReplaceStaged::Png(staged) => &staged.sha256,
            ReplaceStaged::Raw(staged) => &staged.sha256,
        }
    }

    fn size_bytes(&self) -> u64 {
        match self {
            ReplaceStaged::Png(staged) => staged.size_bytes,
            ReplaceStaged::Raw(staged) => staged.size_bytes,
        }
    }

    fn finalize(self) -> Result<PlacedBlob, ApiError> {
        match self {
            ReplaceStaged::Png(staged) => staged.finalize(),
            ReplaceStaged::Raw(staged) => staged.finalize(),
        }
    }
}

struct ReplaceFileInput {
    role: FileRole,
    ordinal: u32,
    name: String,
    mime: String,
    relative_path: Option<String>,
    technical_facts: TechnicalFacts,
    staged: ReplaceStaged,
}

struct PlacedReplaceFile {
    role: FileRole,
    ordinal: u32,
    name: String,
    mime: String,
    relative_path: Option<String>,
    technical_facts: TechnicalFacts,
    placed: PlacedBlob,
}

fn replace_content_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "assets.replace_content";
    let parsed = parse_replace_content(values)?;
    let dry_run = parsed.dry_run;
    let now = now_epoch();
    let now_text = now_rfc3339();

    // Short pre-check: idempotency replay and fast conflict reporting before
    // expensive file copies and decoding.
    let precheck: ReplacePrecheck = {
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        if !dry_run
            && let Some(key) = idempotency_key
            && let Some(replayed) = crate::storage::store::check_idempotency(
                &tx,
                &auth.idempotency_principal(),
                METHOD,
                key,
                &crate::storage::store::params_hash(values),
                now,
            )?
        {
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            return Ok(replayed);
        }
        let asset = load_asset(&tx, &parsed.asset_id)?.ok_or_else(not_found_error)?;
        require_access_asset(&tx, auth, &asset)?;
        match asset.lifecycle {
            LifecycleState::Purged => return Err(not_found_error()),
            LifecycleState::Trashed => return Err(asset_not_active_error()),
            LifecycleState::Active => {}
        }
        let current_version_id = asset
            .current_version_id
            .clone()
            .ok_or_else(not_found_error)?;
        if current_version_id != parsed.expected_version {
            return Err(stale_version_error(
                &tx,
                &asset.asset_id,
                &current_version_id,
            ));
        }
        let current_version =
            load_version(&tx, &current_version_id)?.ok_or_else(not_found_error)?;
        let context = match (&parsed.root_id, &parsed.upload_id) {
            (Some(root_id), None) => {
                let Some(root) = crate::import::roots::find_root(&tx, root_id)? else {
                    return Err(not_found_error());
                };
                crate::import::SourceContext::root(root_id.clone(), root.path)
            }
            (None, Some(upload_id)) => {
                let resolved = crate::import::upload::resolve_for_use(
                    &tx,
                    state.library.root(),
                    upload_id,
                    auth,
                    now,
                    &now_text,
                )?;
                crate::import::SourceContext::upload(resolved)
            }
            _ => unreachable!("source selector was validated"),
        };
        let precheck = ReplacePrecheck {
            current_version_id,
            current_version,
            context,
        };
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        precheck
    };

    let validated_files = crate::import::validate_file_specs(parsed.files.as_deref())?;
    let source_name = crate::import::basename_or_default(&parsed.source);
    let source_path = precheck.context.resolve(state, &parsed.source)?;
    precheck
        .context
        .verify_existing_file(&source_path, &parsed.source, FileRole::Primary, 0)?;
    let (primary_peek, primary_peek_sha, primary_peek_size) =
        crate::preview::media::read_source_bytes(&source_path)?;
    let primary_mime = crate::content::mime_for_path_and_bytes(&parsed.source, &primary_peek);
    let primary_is_still_image = crate::content::is_still_image_mime(&primary_mime);

    let mut replace_files: Vec<ReplaceFileInput> = Vec::with_capacity(1 + validated_files.len());
    let normalized_asset_class: AssetClass;
    let normalized_frame_map: FrameMapView;
    let normalized_sequences: Vec<SequenceView>;
    let normalized_default_sequence: Option<String>;
    let normalized_summary: FrameStructureSummary;
    let warnings: Vec<ImportWarning>;
    let mut content: Option<crate::content::ParsedContent> = None;

    if primary_is_still_image {
        let primary_staged = crate::storage::blob::stage_source_file(
            state.library.root(),
            &source_path,
            source_name.clone(),
        )?;
        check_upload_staged(
            &precheck.context,
            &parsed.source,
            &primary_staged,
            FileRole::Primary,
            0,
        )?;
        let primary_facts = primary_staged.technical_facts();
        replace_files.push(ReplaceFileInput {
            role: FileRole::Primary,
            ordinal: 0,
            name: source_name.clone(),
            mime: primary_mime.clone(),
            relative_path: None,
            technical_facts: primary_facts,
            staged: ReplaceStaged::Png(primary_staged),
        });
        for spec in validated_files {
            let path = precheck
                .context
                .resolve(state, &spec.source)
                .map_err(|error| {
                    crate::import::with_file_context(error, &spec.source, spec.role, spec.ordinal)
                })?;
            precheck
                .context
                .verify_existing_file(&path, &spec.source, spec.role, spec.ordinal)
                .map_err(|error| {
                    crate::import::with_file_context(error, &spec.source, spec.role, spec.ordinal)
                })?;
            let staged = crate::storage::blob::stage_source_file(
                state.library.root(),
                &path,
                spec.name.clone(),
            )
            .map_err(|error| {
                crate::import::with_file_context(error, &spec.source, spec.role, spec.ordinal)
            })?;
            check_upload_staged(
                &precheck.context,
                &spec.source,
                &staged,
                spec.role,
                spec.ordinal,
            )?;
            let facts = staged.technical_facts();
            replace_files.push(ReplaceFileInput {
                role: spec.role,
                ordinal: spec.ordinal,
                name: spec.name.clone(),
                mime: staged.technical_facts().mime.clone(),
                relative_path: None,
                technical_facts: facts,
                staged: ReplaceStaged::Png(staged),
            });
        }
        let file_infos: Vec<crate::assets::frames::SourceFileInfo> = replace_files
            .iter()
            .map(|file| match &file.staged {
                ReplaceStaged::Png(staged) => crate::assets::frames::SourceFileInfo {
                    role: file.role,
                    ordinal: file.ordinal,
                    width: staged.decoded.width,
                    height: staged.decoded.height,
                },
                ReplaceStaged::Raw(_) => unreachable!("png package"),
            })
            .collect();
        let normalized: NormalizedFrameStructure = if parsed.reuse_frame_structure {
            let spec = crate::assets::frames::frame_structure_from_normalized(
                &precheck.current_version.frame_map,
                &precheck.current_version.sequences,
            )?;
            crate::assets::frames::normalize_frame_structure_with_files(&spec, &file_infos)?
        } else {
            let spec = parsed
                .frame_structure
                .clone()
                .unwrap_or(FrameStructureSpec {
                    mode: FrameStructureMode::Single,
                    grid: None,
                    empty_keys: None,
                    frames: None,
                    sequences: None,
                });
            crate::assets::frames::normalize_frame_structure_with_files(&spec, &file_infos)?
        };
        normalized_asset_class = normalized.asset_class;
        normalized_frame_map = normalized.frame_map;
        normalized_sequences = normalized.sequences;
        normalized_default_sequence = normalized.default_sequence;
        normalized_summary = normalized.summary;
        warnings = normalized.warnings;
    } else {
        if parsed.reuse_frame_structure {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "reuse_frame_structure is not applicable to non-PNG packages",
            )
            .with_detail("field", "reuse_frame_structure")
            .with_detail("reason", "frame_structure_not_applicable"));
        }
        if let Some(spec) = &parsed.frame_structure
            && spec.mode != FrameStructureMode::None
        {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "explicit frame_structure is not applicable to non-PNG packages",
            )
            .with_detail("field", "frame_structure")
            .with_detail("reason", "frame_structure_not_applicable"));
        }
        if 1 + validated_files.len() > crate::content::MAX_CONTENT_PACKAGE_FILES {
            return Err(crate::content::limit_error(
                "package_files",
                "file package exceeds the file count limit",
                crate::content::MAX_CONTENT_PACKAGE_FILES,
            ));
        }
        let source_delay = crate::process::fault::content_source_delay();
        if !source_delay.is_zero() {
            std::thread::sleep(source_delay);
        }
        let primary_staged = crate::storage::blob::stage_raw_bytes(
            state.library.root(),
            &primary_peek,
            source_name.clone(),
            primary_mime.clone(),
        )?;
        let primary_sha256 = primary_staged.sha256.clone();
        let primary_size_bytes = primary_staged.size_bytes;
        if primary_sha256 != primary_peek_sha || primary_size_bytes != primary_peek_size {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "staged source digest does not match read snapshot",
            ));
        }
        precheck.context.check_upload_content(
            &parsed.source,
            &primary_sha256,
            primary_size_bytes,
            FileRole::Primary,
            0,
        )?;
        let primary_relative = crate::content::normalize_reference(&parsed.source)
            .unwrap_or_else(|| parsed.source.clone());
        let model_package = crate::content::model::primary_indicates_model_package(
            &primary_relative,
            &primary_mime,
            &primary_peek,
        );
        let primary_facts = crate::content::neutral_facts(
            primary_mime.clone(),
            primary_size_bytes,
            primary_sha256.clone(),
        );
        let mut package_files: Vec<crate::content::PackageFile> =
            Vec::with_capacity(1 + validated_files.len());
        package_files.push(crate::content::PackageFile {
            role: FileRole::Primary,
            ordinal: 0,
            relative_path: primary_relative.clone(),
            name: source_name.clone(),
            mime: primary_mime.clone(),
            bytes: primary_peek,
            sha256: primary_sha256.clone(),
            size_bytes: primary_size_bytes,
            technical_facts: primary_facts.clone(),
            pixels: None,
        });
        let mut texture_budget = crate::content::model::TextureBudget::new();
        let mut extra_inputs = Vec::with_capacity(validated_files.len());
        for spec in validated_files {
            let path = precheck
                .context
                .resolve(state, &spec.source)
                .map_err(|error| {
                    crate::import::with_file_context(error, &spec.source, spec.role, spec.ordinal)
                })?;
            precheck
                .context
                .verify_existing_file(&path, &spec.source, spec.role, spec.ordinal)
                .map_err(|error| {
                    crate::import::with_file_context(error, &spec.source, spec.role, spec.ordinal)
                })?;
            let (bytes, _, _) =
                crate::preview::media::read_source_bytes(&path).map_err(|error| {
                    crate::import::with_file_context(error, &spec.source, spec.role, spec.ordinal)
                })?;
            let source_delay = crate::process::fault::content_source_delay();
            if !source_delay.is_zero() {
                std::thread::sleep(source_delay);
            }
            let mime = crate::content::mime_for_path_and_bytes(&spec.source, &bytes);
            if crate::content::is_still_image_mime(&mime)
                && model_package
                && let Err(error) = texture_budget.reserve_source_bytes(bytes.len() as u64)
            {
                return Err(crate::import::with_file_context(
                    error,
                    &spec.source,
                    spec.role,
                    spec.ordinal,
                ));
            }
            let staged = crate::storage::blob::stage_raw_bytes(
                state.library.root(),
                &bytes,
                spec.name.clone(),
                mime.clone(),
            )
            .map_err(|error| {
                crate::import::with_file_context(error, &spec.source, spec.role, spec.ordinal)
            })?;
            let sha256 = staged.sha256.clone();
            let size_bytes = staged.size_bytes;
            precheck.context.check_upload_content(
                &spec.source,
                &sha256,
                size_bytes,
                spec.role,
                spec.ordinal,
            )?;
            let pixels = if crate::content::is_still_image_mime(&mime) {
                let decoded = crate::preview::media::decode_still_image_bytes(&mime, &bytes)
                    .map_err(|error| {
                        crate::import::with_file_context(
                            error,
                            &spec.source,
                            spec.role,
                            spec.ordinal,
                        )
                    })?;
                if model_package
                    && let Err(error) =
                        texture_budget.reserve_dimensions(decoded.width, decoded.height)
                {
                    return Err(crate::import::with_file_context(
                        error,
                        &spec.source,
                        spec.role,
                        spec.ordinal,
                    ));
                }
                Some(decoded)
            } else {
                None
            };
            let facts = match &pixels {
                Some(pixels) => pixels.image().technical_facts(sha256.clone(), size_bytes),
                None => crate::content::neutral_facts(mime.clone(), size_bytes, sha256.clone()),
            };
            let relative_path = crate::content::normalize_reference(&spec.source)
                .unwrap_or_else(|| spec.source.clone());
            package_files.push(crate::content::PackageFile {
                role: spec.role,
                ordinal: spec.ordinal,
                relative_path: relative_path.clone(),
                name: spec.name.clone(),
                mime: mime.clone(),
                bytes,
                sha256: sha256.clone(),
                size_bytes,
                technical_facts: facts.clone(),
                pixels,
            });
            extra_inputs.push(ReplaceFileInput {
                role: spec.role,
                ordinal: spec.ordinal,
                name: spec.name,
                mime,
                relative_path: Some(relative_path),
                technical_facts: facts,
                staged: ReplaceStaged::Raw(staged),
            });
        }
        let temp_dir = state.library.root().join("tmp").join("content");
        let parsed_content =
            crate::content::parse_package(&package_files[0], &package_files[1..], &temp_dir)?;
        normalized_asset_class = parsed_content.asset_class;
        normalized_frame_map = parsed_content.frame_map.clone();
        normalized_sequences = parsed_content.sequences.clone();
        normalized_default_sequence = parsed_content.default_sequence.clone();
        normalized_summary = parsed_content.frame_structure_summary.clone();
        warnings = parsed_content
            .warnings
            .iter()
            .map(|warning| ImportWarning {
                code: warning.code.clone(),
                message: warning.message.clone(),
                details: warning.details.clone(),
            })
            .collect();
        content = Some(parsed_content);
        replace_files.push(ReplaceFileInput {
            role: FileRole::Primary,
            ordinal: 0,
            name: source_name,
            mime: primary_mime,
            relative_path: Some(primary_relative),
            technical_facts: primary_facts,
            staged: ReplaceStaged::Raw(primary_staged),
        });
        replace_files.extend(extra_inputs);
    }

    if dry_run {
        let file_refs: Vec<FileRefView> = replace_files
            .iter()
            .map(|file| FileRefView {
                role: file.role,
                ordinal: file.ordinal,
                name: file.name.clone(),
                mime: file.mime.clone(),
                blob_sha256: file.staged.sha256().to_string(),
                size_bytes: file.staged.size_bytes(),
                relative_path: file.relative_path.clone(),
                technical_facts: Some(file.technical_facts.clone()),
            })
            .collect();
        let technical_facts = replace_files[0].technical_facts.clone();
        let plan = PlannedVersion {
            asset_class: normalized_asset_class,
            technical_facts,
            file_refs,
            frame_map: normalized_frame_map,
            sequences: normalized_sequences,
            frame_structure_summary: normalized_summary,
        };
        let result = ReplaceContentResult {
            asset_id: parsed.asset_id,
            dry_run: true,
            applied: false,
            previous_version_id: precheck.current_version_id.clone(),
            current_version_id: precheck.current_version_id,
            new_version_id: None,
            version: None,
            plan: Some(plan),
            warnings,
        };
        let value = serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
        return Ok(value);
    }

    let mut placed_files: Vec<PlacedReplaceFile> = Vec::with_capacity(replace_files.len());
    for file in replace_files {
        let placed = file.staged.finalize()?;
        placed_files.push(PlacedReplaceFile {
            role: file.role,
            ordinal: file.ordinal,
            name: file.name,
            mime: file.mime,
            relative_path: file.relative_path,
            technical_facts: file.technical_facts,
            placed,
        });
    }

    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let asset = load_asset(&tx, &parsed.asset_id)?.ok_or_else(not_found_error)?;
    require_access_asset(&tx, auth, &asset)?;
    match asset.lifecycle {
        LifecycleState::Purged => return Err(not_found_error()),
        LifecycleState::Trashed => return Err(asset_not_active_error()),
        LifecycleState::Active => {}
    }
    let current_version_id = asset
        .current_version_id
        .clone()
        .ok_or_else(not_found_error)?;
    if current_version_id != parsed.expected_version {
        return Err(stale_version_error(
            &tx,
            &asset.asset_id,
            &current_version_id,
        ));
    }
    let upload_to_consume = if let Some(upload_id) = &parsed.upload_id {
        crate::import::upload::resolve_for_use(
            &tx,
            state.library.root(),
            upload_id,
            auth,
            now,
            &now_text,
        )?;
        Some(upload_id.clone())
    } else {
        None
    };
    let next_version_number: i64 = crate::storage::db::map_db(
        "version number query",
        tx.query_row(
            "SELECT COALESCE(MAX(version_number), 0) + 1 FROM asset_versions WHERE asset_id = ?1",
            params![parsed.asset_id],
            |row| row.get(0),
        ),
    )?;
    let version_number = next_version_number.max(1) as u32;
    let version_id = uuid::Uuid::new_v4().to_string();
    let created_by = auth.actor_ref();
    let technical_facts = placed_files[0].technical_facts.clone();
    let file_refs: Vec<FileRefView> = placed_files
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
    let primary_blob_sha256 = placed_files[0].placed.sha256.clone();
    insert_version_row(
        &tx,
        &version_id,
        &parsed.asset_id,
        version_number,
        VersionOrigin::ReplaceContent,
        &now_text,
        &created_by,
        &file_refs,
        &technical_facts,
        &normalized_frame_map,
        &normalized_sequences,
        normalized_default_sequence.as_deref(),
        &normalized_summary,
    )?;
    crate::storage::db::map_db(
        "asset current version update",
        tx.execute(
            "UPDATE assets
             SET asset_class = ?1, current_version_id = ?2, updated_at = ?3
             WHERE asset_id = ?4",
            params![
                asset_class_as_str(normalized_asset_class),
                version_id,
                now_text,
                parsed.asset_id
            ],
        ),
    )?;
    if let Some(upload_id) = &upload_to_consume {
        crate::import::upload::consume_in_tx(&tx, upload_id, None, &now_text)?;
    }
    // Invalidation reads the row as it is now so a revision it writes is
    // based on the new current version.
    let asset = load_asset(&tx, &parsed.asset_id)?.ok_or_else(not_found_error)?;
    crate::metadata::commands::invalidate_on_version_change_tx(
        &tx,
        &asset,
        &version_id,
        &now_text,
    )?;
    for file in &placed_files {
        ensure_blob_row(&tx, &file.placed.sha256, file.placed.size_bytes, &now_text)?;
    }
    // Old versions' content profiles/units are derived data and are cleaned
    // on content replacement; new content is stored with the new version.
    crate::content::delete_content_for_asset_except(&tx, &parsed.asset_id, &version_id)?;
    if let Some(parsed_content) = &content {
        crate::content::insert_parsed_content_tx(
            &tx,
            &version_id,
            &parsed.asset_id,
            parsed_content,
            &now_text,
        )?;
    }
    let version_view = VersionRow {
        version_id: version_id.clone(),
        asset_id: parsed.asset_id.clone(),
        version_number,
        origin: VersionOrigin::ReplaceContent,
        created_at: now_text.clone(),
        created_by,
        file_refs,
        technical_facts,
        frame_map: normalized_frame_map.clone(),
        sequences: normalized_sequences.clone(),
        default_sequence: normalized_default_sequence.clone(),
        summary: normalized_summary.clone(),
    }
    .view();
    let resource = format!("asset:{}", parsed.asset_id);
    let mut audit_detail = serde_json::Map::new();
    audit_detail.insert("previous_version_id".to_string(), json!(current_version_id));
    audit_detail.insert("version_id".to_string(), json!(version_id));
    audit_detail.insert("version_number".to_string(), json!(version_number));
    audit_detail.insert("blob_sha256".to_string(), json!(primary_blob_sha256));
    audit_detail.insert(
        "asset_class".to_string(),
        json!(asset_class_as_str(normalized_asset_class)),
    );
    if let Some(parsed_content) = &content {
        audit_detail.insert(
            "content_format".to_string(),
            json!(parsed_content.format_id),
        );
    }
    if parsed.reuse_frame_structure {
        audit_detail.insert("reused_frame_structure".to_string(), json!(true));
    }
    crate::storage::store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some(&resource),
            "ok",
            None,
            Value::Object(audit_detail),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    crate::analysis::on_version_created_tx(&tx, &parsed.asset_id, &version_id, &now_text)?;
    crate::storage::store::insert_outbox(
        &tx,
        "derived.version_stats",
        &json!({ "asset_id": parsed.asset_id, "version_id": version_id }),
        &now_text,
    )
    .map_err(|error| crate::storage::db::internal_error("outbox insert", error))?;
    crate::storage::store::insert_outbox(
        &tx,
        "derived.preview",
        &json!({ "asset_id": parsed.asset_id, "version_id": version_id }),
        &now_text,
    )
    .map_err(|error| crate::storage::db::internal_error("outbox insert", error))?;
    crate::storage::store::insert_event(
        &tx,
        "asset.version_created",
        &now_text,
        &json!({
            "asset_id": parsed.asset_id,
            "version_id": version_id,
            "version_number": version_number,
            "origin": "replace_content",
            "actor": auth.event_actor(),
        }),
    )
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    crate::storage::store::bump_index_generation(&tx)?;

    let result = ReplaceContentResult {
        asset_id: parsed.asset_id.clone(),
        dry_run: false,
        applied: true,
        previous_version_id: current_version_id,
        current_version_id: version_id.clone(),
        new_version_id: Some(version_id),
        version: Some(version_view),
        plan: None,
        warnings,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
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
    drop(conn);
    drop(placed_files);
    if let Some(upload_id) = &upload_to_consume {
        crate::import::upload::remove_upload_dir(state.library.root(), upload_id);
    }
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok(value)
}

fn check_upload_staged(
    context: &crate::import::SourceContext,
    source: &str,
    staged: &crate::storage::blob::StagedBlob,
    role: FileRole,
    ordinal: u32,
) -> Result<(), ApiError> {
    let Some((expected_sha, expected_size)) = context.expected_upload_file(source) else {
        return Ok(());
    };
    if expected_sha != staged.sha256 || expected_size != staged.size_bytes {
        return Err(crate::import::conflict_source_changed_with_role(
            source,
            Some(&staged.sha256),
            Some(staged.size_bytes),
            role,
            ordinal,
        ));
    }
    Ok(())
}

struct ParsedReplace {
    asset_id: String,
    expected_version: String,
    root_id: Option<String>,
    upload_id: Option<String>,
    source: String,
    files: Option<Vec<FileSpec>>,
    frame_structure: Option<FrameStructureSpec>,
    reuse_frame_structure: bool,
    dry_run: bool,
}

fn parse_replace_content(values: &Value) -> Result<ParsedReplace, ApiError> {
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "asset_id"
                | "expected_version"
                | "root_id"
                | "upload_id"
                | "source"
                | "files"
                | "frame_structure"
                | "reuse_frame_structure"
                | "dry_run"
        ) {
            return Err(crate::process::params::unknown_field(
                key,
                "assets.replace_content params",
            ));
        }
    }
    let required_string = |field: &str| -> Result<String, ApiError> {
        let value = object.get(field).ok_or_else(|| {
            crate::process::params::invalid_params(format!("missing field `{field}`"))
                .with_detail("field", field)
                .with_detail("reason", "missing_field")
        })?;
        Ok(crate::process::params::require_string(value, field, false)?.to_string())
    };
    let optional_string = |field: &str| -> Result<Option<String>, ApiError> {
        match object.get(field) {
            None => Ok(None),
            Some(value) => Ok(Some(
                crate::process::params::require_string(value, field, false)?.to_string(),
            )),
        }
    };
    let asset_id = required_string("asset_id")?;
    let expected_version = required_string("expected_version")?;
    let root_id = optional_string("root_id")?;
    let upload_id = optional_string("upload_id")?;
    let (root_id, upload_id) = match (root_id, upload_id) {
        (Some(root_id), None) => (Some(root_id), None),
        (None, Some(upload_id)) => (None, Some(upload_id)),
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
    let source = required_string("source")?;
    let files = match object.get("files") {
        None => None,
        Some(raw) => Some(
            serde_json::from_value::<Vec<FileSpec>>(raw.clone())
                .map_err(crate::process::params::map_serde_error)?,
        ),
    };
    let dry_run = crate::process::params::optional_bool(object, "dry_run")?.unwrap_or(false);
    let frame_structure = match object.get("frame_structure") {
        None => None,
        Some(raw) => Some(
            serde_json::from_value::<FrameStructureSpec>(raw.clone())
                .map_err(crate::process::params::map_serde_error)?,
        ),
    };
    let reuse_frame_structure =
        crate::process::params::optional_bool(object, "reuse_frame_structure")?.unwrap_or(false);
    if reuse_frame_structure && frame_structure.is_some() {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "reuse_frame_structure and frame_structure are mutually exclusive",
        )
        .with_detail("field", "reuse_frame_structure")
        .with_detail("reason", "conflicting_frame_structure_options"));
    }
    Ok(ParsedReplace {
        asset_id,
        expected_version,
        root_id,
        upload_id,
        source,
        files,
        frame_structure,
        reuse_frame_structure,
        dry_run,
    })
}
