//! `assets.export` submission: per-item plans, replay checks and job creation.

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};
use shiori_api::{
    ApiError, AssetClass, EXPORT_PROCESSOR_ID, EXPORT_PROCESSOR_VERSION, ErrorCode, ExportMode,
    ExportParams, ExportSubmitItem, ExportSubmitResult, IDEMPOTENCY_RETENTION_SECONDS, JobKind,
    JobOwnerKind, JobStatus, MAX_EXPORT_OUTPUT_FILE_BYTES, MAX_EXPORT_OUTPUTS,
    MAX_EXPORT_TOTAL_BYTES, ProcessorRef, TimedSamplingSpec,
};

use super::spec::{
    ExportItemPlan, ParsedSpec, conflict_error, parse_export_params, resolve_target_path,
    validate_export_target_dir, validate_relative_dir_syntax, with_item_context,
};
use crate::assets;
use crate::jobs::NewJob;
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::canonical_json::canonical_json_string;
use crate::storage::time::{now_epoch, now_rfc3339};

fn load_export_plans(
    conn: &mut Connection,
    params: &ExportParams,
    spec: &ParsedSpec,
    scope: &crate::access::AccessScope,
) -> Result<(Vec<ExportItemPlan>, Option<u64>, bool), ApiError> {
    let mut plans = Vec::with_capacity(params.items.len());
    let mut package_source_files = false;
    let mut total_outputs: u64 = 0;
    let mut total_source_bytes: u64 = 0;
    let mut source_bytes_present = false;
    for (index, item) in params.items.iter().enumerate() {
        let index_u32 = index as u32;
        let asset = assets::load_asset(conn, &item.asset_id)?.ok_or_else(|| {
            with_item_context(
                ApiError::new(ErrorCode::NotFound, "resource not found"),
                index_u32,
                &item.asset_id,
            )
        })?;
        if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
            return Err(with_item_context(
                ApiError::new(ErrorCode::NotFound, "resource not found"),
                index_u32,
                &item.asset_id,
            ));
        }
        match asset.lifecycle {
            shiori_api::LifecycleState::Active => {}
            shiori_api::LifecycleState::Trashed => {
                return Err(with_item_context(
                    ApiError::new(ErrorCode::Conflict, "asset is not active")
                        .with_detail("reason", "asset_not_active"),
                    index_u32,
                    &item.asset_id,
                ));
            }
            shiori_api::LifecycleState::Purged => {
                return Err(with_item_context(
                    ApiError::new(ErrorCode::NotFound, "resource not found")
                        .with_detail("reason", "asset_purged"),
                    index_u32,
                    &item.asset_id,
                ));
            }
        }
        let (version_id, bind_current) = match &item.version_id {
            Some(version_id) => (version_id.clone(), false),
            None => {
                let Some(version_id) = asset.current_version_id.clone() else {
                    return Err(with_item_context(
                        ApiError::new(ErrorCode::NotFound, "resource not found"),
                        index_u32,
                        &item.asset_id,
                    ));
                };
                (version_id, true)
            }
        };
        let version = assets::load_version(conn, &version_id)?
            .filter(|version| version.asset_id == item.asset_id)
            .ok_or_else(|| {
                with_item_context(
                    ApiError::new(ErrorCode::NotFound, "resource not found"),
                    index_u32,
                    &item.asset_id,
                )
            })?;
        let asset_class = assets::asset_class_for_version(&*conn, &version)?;
        let (selection_json, output_count, output_bytes) = match spec.mode {
            ExportMode::Frames => {
                if version.frame_map.mode == shiori_api::FrameStructureMode::None {
                    return Err(with_item_context(
                        ApiError::new(
                            ErrorCode::UnsupportedType,
                            "frame export is not supported for non-frame assets",
                        )
                        .with_detail("reason", "unsupported_asset_class")
                        .with_detail("asset_class", assets::asset_class_as_str(asset_class))
                        .with_detail("preview_method", "content.preview"),
                        index_u32,
                        &item.asset_id,
                    ));
                }
                let resolved = crate::export::manifest::resolve_export_selection(
                    ExportMode::Frames,
                    spec.selection.as_ref(),
                    &version,
                )
                .map_err(|error| with_item_context(error, index_u32, &item.asset_id))?
                .ok_or_else(|| {
                    crate::storage::db::internal_error(
                        "export selection",
                        "frames selection was not resolved",
                    )
                })?;
                let frames =
                    crate::export::manifest::selected_output_frames(&resolved, &version)
                        .map_err(|error| with_item_context(error, index_u32, &item.asset_id))?;
                let selection_json = canonical_json_string(&resolved.normalized_json())
                    .map_err(|error| with_item_context(error, index_u32, &item.asset_id))?;
                (selection_json, frames.len() as u32, None)
            }
            ExportMode::TimedFrames => {
                return Err(with_item_context(
                    ApiError::new(
                        ErrorCode::Internal,
                        "timed export plans require the timed preflight",
                    ),
                    index_u32,
                    &item.asset_id,
                ));
            }
            ExportMode::SourceFiles => {
                crate::export::manifest::resolve_export_selection(
                    ExportMode::SourceFiles,
                    spec.selection.as_ref(),
                    &version,
                )
                .map_err(|error| with_item_context(error, index_u32, &item.asset_id))?;
                let mut bytes = 0u64;
                if crate::export::manifest::is_package_version(&version) {
                    package_source_files = true;
                }
                for file_ref in &version.file_refs {
                    if file_ref.size_bytes > MAX_EXPORT_OUTPUT_FILE_BYTES {
                        return Err(with_item_context(
                            ApiError::new(
                                ErrorCode::InvalidRequest,
                                "export output file exceeds 64 MiB limit",
                            )
                            .with_detail("field", "items")
                            .with_detail("reason", "output_file_too_large")
                            .with_detail("max_bytes", MAX_EXPORT_OUTPUT_FILE_BYTES),
                            index_u32,
                            &item.asset_id,
                        ));
                    }
                    bytes = bytes.saturating_add(file_ref.size_bytes);
                }
                source_bytes_present = true;
                total_source_bytes = total_source_bytes.saturating_add(bytes);
                (
                    "{}".to_string(),
                    version.file_refs.len() as u32,
                    Some(bytes),
                )
            }
        };
        total_outputs = total_outputs.saturating_add(output_count as u64);
        if total_outputs > MAX_EXPORT_OUTPUTS as u64 {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "export output count exceeds limit",
            )
            .with_detail("field", "items")
            .with_detail("reason", "output_count_limit_exceeded")
            .with_detail("max_outputs", MAX_EXPORT_OUTPUTS));
        }
        if spec.mode == ExportMode::SourceFiles && total_source_bytes > MAX_EXPORT_TOTAL_BYTES {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "export total output bytes exceed limit",
            )
            .with_detail("field", "items")
            .with_detail("reason", "export_total_bytes_limit_exceeded")
            .with_detail("max_bytes", MAX_EXPORT_TOTAL_BYTES));
        }
        plans.push(ExportItemPlan {
            index: index_u32,
            asset_id: item.asset_id.clone(),
            version_id,
            asset_class,
            bind_current,
            selection_json,
            output_count,
            output_bytes,
        });
    }
    Ok((
        plans,
        source_bytes_present.then_some(total_source_bytes),
        package_source_files,
    ))
}

fn prepare_timed_export_plans(
    state: &CoreState,
    auth: &AuthContext,
    params: &ExportParams,
    timed_spec: &TimedSamplingSpec,
) -> Result<(Vec<ExportItemPlan>, Option<u64>, bool), ApiError> {
    let scope = {
        let conn = state.db.lock();
        crate::access::AccessScope::load(&conn, auth)?
    };
    let mut plans = Vec::with_capacity(params.items.len());
    let mut total_outputs: u64 = 0;
    for (index, item) in params.items.iter().enumerate() {
        let index_u32 = index as u32;
        let (asset, version, bind_current, version_class) = {
            let conn = state.db.lock();
            let asset = assets::load_asset(&conn, &item.asset_id)?.ok_or_else(|| {
                with_item_context(
                    ApiError::new(ErrorCode::NotFound, "resource not found"),
                    index_u32,
                    &item.asset_id,
                )
            })?;
            if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
                return Err(with_item_context(
                    ApiError::new(ErrorCode::NotFound, "resource not found"),
                    index_u32,
                    &item.asset_id,
                ));
            }
            match asset.lifecycle {
                shiori_api::LifecycleState::Active => {}
                shiori_api::LifecycleState::Trashed => {
                    return Err(with_item_context(
                        ApiError::new(ErrorCode::Conflict, "asset is not active")
                            .with_detail("reason", "asset_not_active"),
                        index_u32,
                        &item.asset_id,
                    ));
                }
                shiori_api::LifecycleState::Purged => {
                    return Err(with_item_context(
                        ApiError::new(ErrorCode::NotFound, "resource not found")
                            .with_detail("reason", "asset_purged"),
                        index_u32,
                        &item.asset_id,
                    ));
                }
            }
            let (version_id, bind_current) = match &item.version_id {
                Some(version_id) => (version_id.clone(), false),
                None => {
                    let Some(version_id) = asset.current_version_id.clone() else {
                        return Err(with_item_context(
                            ApiError::new(ErrorCode::NotFound, "resource not found"),
                            index_u32,
                            &item.asset_id,
                        ));
                    };
                    (version_id, true)
                }
            };
            let version = assets::load_version(&conn, &version_id)?
                .filter(|version| version.asset_id == item.asset_id)
                .ok_or_else(|| {
                    with_item_context(
                        ApiError::new(ErrorCode::NotFound, "resource not found"),
                        index_u32,
                        &item.asset_id,
                    )
                })?;
            let version_class = assets::asset_class_for_version(&conn, &version)?;
            (asset, version, bind_current, version_class)
        };
        if version_class != AssetClass::TimedMedia {
            return Err(with_item_context(
                ApiError::new(
                    ErrorCode::UnsupportedType,
                    "timed frame export is only supported for timed media assets",
                )
                .with_detail("reason", "unsupported_asset_class")
                .with_detail("asset_class", assets::asset_class_as_str(version_class)),
                index_u32,
                &item.asset_id,
            ));
        }
        let _ = asset;
        let resolved = crate::timed::resolve_timed_track(
            state,
            &item.asset_id,
            &version,
            timed_spec.track_id.as_deref(),
        )
        .map_err(|error| with_item_context(error, index_u32, &item.asset_id))?;
        let plan = crate::timed::build_timed_sampling_plan(
            &version.version_id,
            timed_spec,
            &resolved.track,
            &resolved.tools,
        )
        .map_err(|error| with_item_context(error, index_u32, &item.asset_id))?;
        crate::timed::map_targets_to_frames(&plan, &resolved.track, &resolved.frames)
            .map_err(|error| with_item_context(error, index_u32, &item.asset_id))?;
        let output_count = plan.target_count;
        total_outputs = total_outputs.saturating_add(u64::from(output_count));
        if total_outputs > MAX_EXPORT_OUTPUTS as u64 {
            return Err(ApiError::new(
                ErrorCode::InvalidRequest,
                "export output count exceeds limit",
            )
            .with_detail("field", "items")
            .with_detail("reason", "output_count_limit_exceeded")
            .with_detail("max_outputs", MAX_EXPORT_OUTPUTS));
        }
        let selection_value = json!({
            "scope": "timed",
            "timed": plan.spec,
            "plan": plan,
        });
        let selection_json = canonical_json_string(&selection_value)
            .map_err(|error| with_item_context(error, index_u32, &item.asset_id))?;
        plans.push(ExportItemPlan {
            index: index_u32,
            asset_id: item.asset_id.clone(),
            version_id: version.version_id.clone(),
            asset_class: version_class,
            bind_current,
            selection_json,
            output_count,
            output_bytes: None,
        });
    }
    Ok((plans, None, false))
}

fn check_replay(
    conn: &Connection,
    principal: &str,
    method: &str,
    key: Option<&str>,
    hash: &str,
    now: i64,
) -> Result<Option<Value>, ApiError> {
    let Some(key) = key else { return Ok(None) };
    crate::storage::store::check_idempotency(conn, principal, method, key, hash, now)
}

fn sanitize_export_replay(
    conn: &Connection,
    auth: &AuthContext,
    mut value: Value,
) -> Result<Value, ApiError> {
    if auth.is_admin() {
        return Ok(value);
    }
    let scope = crate::access::AccessScope::load(conn, auth)?;
    if scope.is_unrestricted() {
        return Ok(value);
    }
    if let Some(items) = value.get_mut("items").and_then(Value::as_array_mut) {
        let mut visible = Vec::with_capacity(items.len());
        for item in items.drain(..) {
            let keep = match item.get("asset_id").and_then(Value::as_str) {
                Some(asset_id) => scope.can_read_asset_by_id(conn, asset_id)?,
                None => true,
            };
            if keep {
                visible.push(item);
            }
        }
        *items = visible;
    }
    Ok(value)
}

fn recheck_items_for_submit(
    conn: &Connection,
    plans: &[ExportItemPlan],
    scope: &crate::access::AccessScope,
) -> Result<(), ApiError> {
    for plan in plans {
        let asset = assets::load_asset(conn, &plan.asset_id)?;
        let Some(asset) = asset else {
            return Err(with_item_context(
                ApiError::new(ErrorCode::NotFound, "resource not found"),
                plan.index,
                &plan.asset_id,
            ));
        };
        if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) {
            return Err(with_item_context(
                ApiError::new(ErrorCode::NotFound, "resource not found"),
                plan.index,
                &plan.asset_id,
            ));
        }
        match asset.lifecycle {
            shiori_api::LifecycleState::Active => {}
            shiori_api::LifecycleState::Trashed => {
                return Err(with_item_context(
                    ApiError::new(ErrorCode::Conflict, "asset is not active")
                        .with_detail("reason", "asset_not_active"),
                    plan.index,
                    &plan.asset_id,
                ));
            }
            shiori_api::LifecycleState::Purged => {
                return Err(with_item_context(
                    ApiError::new(ErrorCode::NotFound, "resource not found")
                        .with_detail("reason", "asset_purged"),
                    plan.index,
                    &plan.asset_id,
                ));
            }
        }
        if plan.bind_current {
            match asset.current_version_id.as_deref() {
                Some(current) if current == plan.version_id => {}
                Some(current) => {
                    let error = assets::stale_version_error(conn, &plan.asset_id, current);
                    return Err(with_item_context(error, plan.index, &plan.asset_id));
                }
                None => {
                    return Err(with_item_context(
                        ApiError::new(ErrorCode::NotFound, "resource not found"),
                        plan.index,
                        &plan.asset_id,
                    ));
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn submit(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match submit_inner(state, auth, values, idempotency_key, request_id) {
        Ok((value, audit_written)) => (Ok(value), audit_written),
        Err(error) => (Err(error), false),
    }
}

fn submit_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<(Value, bool), ApiError> {
    const METHOD: &str = "assets.export";
    let (params, spec) = parse_export_params(values)?;
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);

    {
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        if let Some(replayed) = check_replay(&tx, &principal, METHOD, idempotency_key, &hash, now)?
        {
            let replayed = sanitize_export_replay(&tx, auth, replayed)?;
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            return Ok((replayed, true));
        }
        crate::storage::db::map_db("transaction commit", tx.commit())?;
    }

    let delivery_id = uuid::Uuid::new_v4().to_string();
    let job_id = crate::jobs::new_job_id();
    let relative_dir = params
        .relative_dir
        .clone()
        .unwrap_or_else(|| format!("shiori-export-{delivery_id}"));
    validate_relative_dir_syntax(&relative_dir)?;

    let canonical_target_dir = validate_export_target_dir(state, &params.target_dir)?;
    let target_path = resolve_target_path(&canonical_target_dir, &relative_dir)?;
    let (plans, _total_source_bytes, package_source_files) = if spec.mode == ExportMode::TimedFrames
    {
        prepare_timed_export_plans(
            state,
            auth,
            &params,
            spec.timed.as_ref().ok_or_else(|| {
                crate::storage::db::internal_error("timed export", "timed spec is missing")
            })?,
        )?
    } else {
        let mut conn = state.db.lock();
        let scope = crate::access::AccessScope::load(&conn, auth)?;
        load_export_plans(&mut conn, &params, &spec, &scope)?
    };
    let submit_processor = if spec.mode == ExportMode::TimedFrames {
        (
            crate::timed::TIMED_EXPORT_PROCESSOR_ID,
            crate::timed::TIMED_EXPORT_PROCESSOR_VERSION,
        )
    } else if package_source_files {
        ("shiori-export-package", "1")
    } else {
        (EXPORT_PROCESSOR_ID, EXPORT_PROCESSOR_VERSION)
    };

    let owner_kind = match auth {
        AuthContext::Admin => "admin",
        AuthContext::Session(_) => "session",
    };
    let owner_session_id = auth.session().map(|row| row.session_id.clone());
    let library_visible = matches!(auth, AuthContext::Admin);

    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(replayed) = check_replay(&tx, &principal, METHOD, idempotency_key, &hash, now)? {
        let replayed = sanitize_export_replay(&tx, auth, replayed)?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok((replayed, true));
    }
    let submit_scope = crate::access::AccessScope::load(&tx, auth)?;
    recheck_items_for_submit(&tx, &plans, &submit_scope)?;
    let duplicate: Option<String> = crate::storage::db::map_db(
        "export delivery duplicate check",
        tx.query_row(
            "SELECT delivery_id FROM export_deliveries WHERE target_path = ?1",
            params![target_path.to_string_lossy()],
            |row| row.get(0),
        )
        .optional(),
    )?;
    if duplicate.is_some() {
        return Err(conflict_error(
            "target_exists",
            "an export delivery already targets this path",
        ));
    }
    let target_path_text = target_path.to_string_lossy().into_owned();
    crate::storage::db::map_db(
        "export delivery insert",
        tx.execute(
            "INSERT INTO export_deliveries(
                delivery_id, job_id, owner_kind, owner_session_id, library_visible,
                root_id, target_relative_path, target_path, status,
                manifest_schema, manifest_sha256, manifest_size_bytes, manifest_json,
                processor_id, processor_version, item_count, output_count, total_bytes,
                created_at, started_at, delivered_at, failed_at, error_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'queued',
                       NULL, NULL, NULL, NULL, ?9, ?10, ?11, 0, 0, ?12, NULL, NULL, NULL, NULL)",
            params![
                delivery_id,
                job_id,
                owner_kind,
                owner_session_id,
                if library_visible { 1i64 } else { 0i64 },
                "",
                target_path_text,
                target_path_text,
                submit_processor.0,
                submit_processor.1,
                plans.len() as i64,
                now_text,
            ],
        ),
    )?;
    for plan in &plans {
        crate::storage::db::map_db(
            "export delivery item insert",
            tx.execute(
                "INSERT INTO export_delivery_items(
                    delivery_id, item_index, asset_id, version_id, bind_current,
                    selection_json, status, output_count, output_bytes, error_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'queued', 0, 0, NULL)",
                params![
                    delivery_id,
                    plan.index as i64,
                    plan.asset_id,
                    plan.version_id,
                    if plan.bind_current { 1i64 } else { 0i64 },
                    plan.selection_json,
                ],
            ),
        )?;
    }
    let job_owner_kind = if library_visible {
        JobOwnerKind::Admin
    } else {
        JobOwnerKind::Session
    };
    let item_inputs: Vec<crate::jobs::JobItemInput> = plans
        .iter()
        .map(|plan| crate::jobs::JobItemInput {
            index: plan.index,
            payload: json!({
                "asset_id": plan.asset_id,
                "version_id": plan.version_id,
            }),
        })
        .collect();
    crate::jobs::insert_job(
        &tx,
        &NewJob {
            job_id: job_id.clone(),
            kind: JobKind::ExportAssets,
            owner_kind: job_owner_kind,
            owner_session_id: if library_visible {
                None
            } else {
                owner_session_id.clone()
            },
            library_visible,
            total: plans.len() as u32,
            payload: json!({
                "delivery_id": delivery_id,
                "mode": spec.mode.as_str(),
            }),
            created_at: now_text.clone(),
        },
        &item_inputs,
    )?;
    let audit_selection = spec
        .selection
        .as_ref()
        .map(|selection| {
            let mut object = Map::new();
            if let Some(scope) = selection.scope {
                object.insert(
                    "scope".to_string(),
                    Value::String(scope.as_str().to_string()),
                );
            }
            if let Some(sequence) = &selection.sequence {
                object.insert("sequence".to_string(), Value::String(sequence.clone()));
            }
            if let Some(frame_keys) = &selection.frame_keys {
                object.insert("frame_keys".to_string(), json!(frame_keys));
            }
            Value::Object(object)
        })
        .unwrap_or(Value::Null);
    let resource = format!("delivery:{delivery_id}");
    let mut audit_detail = json!({
        "job_id": job_id,
        "target_path": target_path_text,
        "item_count": plans.len(),
        "mode": spec.mode.as_str(),
        "selection": audit_selection,
    });
    if let Some(timed) = &spec.timed
        && let Some(object) = audit_detail.as_object_mut()
    {
        object.insert("timed".to_string(), json!(timed));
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
            audit_detail,
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    let result = ExportSubmitResult {
        job_id: job_id.clone(),
        delivery_id: delivery_id.clone(),
        status: JobStatus::Queued,
        target_path: target_path_text,
        processor: ProcessorRef {
            id: submit_processor.0.to_string(),
            version: submit_processor.1.to_string(),
        },
        items: plans
            .iter()
            .map(|plan| ExportSubmitItem {
                index: plan.index,
                asset_id: plan.asset_id.clone(),
                version_id: plan.version_id.clone(),
                asset_class: plan.asset_class,
                output_count: plan.output_count,
                output_bytes: plan.output_bytes,
            })
            .collect(),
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
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok((value, true))
}
