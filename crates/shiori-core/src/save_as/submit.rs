//! `assets.save_as` submission: access rechecks, precheck and job creation.

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetClass, ErrorCode, ExportManifest, FieldSourceKind, FrameStructureMode,
    IDEMPOTENCY_RETENTION_SECONDS, JobKind, JobOwnerKind, JobStatus, SaveAsSelection,
    SaveAsSubmitResult, SaveAsTiming, SelectionScope, TimedSamplingPlan,
};

use super::job_payload::save_as_stale_error;
use super::params::{METHOD_SUBMIT, RawSaveAs, invalid, parse_raw_params, parse_save_as_metadata};
use super::selection::{PreparedTimedSaveAs, ResolvedSaveAsSelection, resolve_save_as_selection};
use crate::assets::{self};
use crate::jobs::NewJob;
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::canonical_json::canonical_json_string;
use crate::storage::time::{now_epoch, now_rfc3339};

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

fn prepare_timed_save_as(
    state: &CoreState,
    auth: &AuthContext,
    raw: &RawSaveAs,
    selection: &SaveAsSelection,
) -> Result<PreparedTimedSaveAs, ApiError> {
    let spec = selection.timed.as_ref().ok_or_else(|| {
        invalid(
            "timed selection requires a timed specification",
            "selection.timed",
            "missing_field",
        )
    })?;
    let (version, version_class) = {
        let conn = state.db.lock();
        let asset = assets::load_asset(&conn, &raw.asset_id)?
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
        assets::require_access_asset(&conn, auth, &asset)?;
        match asset.lifecycle {
            shiori_api::LifecycleState::Active => {}
            shiori_api::LifecycleState::Trashed => {
                return Err(ApiError::new(ErrorCode::Conflict, "asset is not active")
                    .with_detail("reason", "asset_not_active"));
            }
            shiori_api::LifecycleState::Purged => {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found")
                    .with_detail("reason", "asset_purged"));
            }
        }
        let version_id = match &raw.version_id {
            Some(version_id) => version_id.clone(),
            None => asset
                .current_version_id
                .clone()
                .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?,
        };
        let version = assets::load_version(&conn, &version_id)?
            .filter(|version| version.asset_id == raw.asset_id)
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
        let version_class = assets::asset_class_for_version(&conn, &version)?;
        (version, version_class)
    };
    if version_class != AssetClass::TimedMedia {
        return Err(invalid(
            "timed selection is only supported for timed media assets",
            "selection.scope",
            "timed_not_applicable",
        ));
    }
    let resolved =
        crate::timed::resolve_timed_track(state, &raw.asset_id, &version, spec.track_id.as_deref())
            .map_err(|error| {
                if error.details.get("field").and_then(Value::as_str) == Some("timed.track_id") {
                    error.with_detail("field", "selection.timed.track_id")
                } else {
                    error
                }
            })?;
    let plan = crate::timed::build_timed_sampling_plan(
        &version.version_id,
        spec,
        &resolved.track,
        &resolved.tools,
    )?;
    crate::timed::map_targets_to_frames(&plan, &resolved.track, &resolved.frames)?;
    let base_timing = selection.timing.clone().unwrap_or(SaveAsTiming {
        fps: None,
        frame_durations_ms: None,
        loop_play: true,
        pivot: None,
    });
    if base_timing.frame_durations_ms.is_some() {
        return Err(invalid(
            "frame_durations_ms is not allowed for timed selection",
            "selection.timing.frame_durations_ms",
            "field_not_allowed",
        ));
    }
    let fps = base_timing
        .fps
        .unwrap_or_else(|| plan.spec.sample_rate_hz.as_f64());
    if !fps.is_finite() || fps <= 0.0 || fps > 1000.0 {
        return Err(invalid(
            "fps must be greater than 0 and at most 1000",
            "selection.timing.fps",
            "invalid_fps",
        ));
    }
    let timing = SaveAsTiming {
        fps: Some(fps),
        frame_durations_ms: None,
        loop_play: base_timing.loop_play,
        pivot: base_timing.pivot,
    };
    Ok(PreparedTimedSaveAs { plan, timing })
}

fn delivery_timed_mismatch(field: &str, message: impl Into<String>) -> ApiError {
    invalid(message, field, "delivery_timed_mismatch")
}

fn verify_delivery_timed_spec_tx(
    conn: &Connection,
    delivery_id: &str,
    item_index: u32,
    plan: &TimedSamplingPlan,
) -> Result<(), ApiError> {
    let manifest_json: Option<String> = crate::storage::db::map_db(
        "save_as delivery manifest read",
        conn.query_row(
            "SELECT manifest_json FROM export_deliveries WHERE delivery_id = ?1",
            params![delivery_id],
            |row| row.get(0),
        )
        .optional(),
    )?;
    let Some(manifest_json) = manifest_json else {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "delivery manifest is missing",
        ));
    };
    let manifest: ExportManifest = serde_json::from_str(&manifest_json)
        .map_err(|error| crate::storage::db::internal_error("delivery manifest decode", error))?;
    let Some(item) = manifest.items.iter().find(|item| item.index == item_index) else {
        return Err(delivery_timed_mismatch(
            "delivery_item_index",
            "delivery item is missing from the manifest",
        ));
    };
    let Some(timed) = item.timed_frames.as_ref() else {
        return Err(delivery_timed_mismatch(
            "delivery_item_index",
            "delivery item is not a timed frame export",
        ));
    };
    let spec_matches = timed.spec.track_id == plan.spec.track_id
        && timed.spec.start_ms == plan.spec.start_ms
        && timed.spec.end_ms == plan.spec.end_ms
        && timed.spec.sample_rate_hz == plan.spec.sample_rate_hz
        && timed.spec.playback_fps == plan.spec.playback_fps
        && timed.track_id == plan.track_id
        && timed.time_base == plan.time_base
        && timed.frames.len() == plan.targets.len();
    if !spec_matches {
        return Err(delivery_timed_mismatch(
            "delivery_item_index",
            "delivery timed sampling plan does not match the request",
        ));
    }
    for (frame, target) in timed.frames.iter().zip(plan.targets.iter()) {
        if frame.index != target.index
            || frame.frame_key != target.frame_key
            || frame.target_time != target.target_time
        {
            return Err(delivery_timed_mismatch(
                "delivery_item_index",
                "delivery timed frame mapping does not match the request",
            ));
        }
    }
    Ok(())
}

fn submit_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<(Value, bool), ApiError> {
    let raw = parse_raw_params(values)?;
    let placement_path = raw
        .placement
        .as_ref()
        .map(|placement| placement.path.clone())
        .unwrap_or_else(|| "/".to_string());
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);
    {
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        if let Some(key) = idempotency_key
            && let Some(replayed) = crate::storage::store::check_idempotency(
                &tx,
                &principal,
                METHOD_SUBMIT,
                key,
                &hash,
                now,
            )?
        {
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            return Ok((replayed, true));
        }
        crate::storage::db::map_db("transaction commit", tx.commit())?;
    }
    let normalizer = {
        let conn = state.db.lock();
        crate::metadata::controlled_terms::load_normalizer(&conn)?
    };
    let provided_metadata = parse_save_as_metadata(raw.metadata.as_ref(), &normalizer)?;
    let metadata_provided = raw.metadata.is_some();
    let provided_metadata_value = serde_json::to_value(&provided_metadata)
        .map_err(|error| crate::storage::db::internal_error("metadata encode", error))?;

    let owner_kind = match auth {
        AuthContext::Admin => JobOwnerKind::Admin,
        AuthContext::Session(_) => JobOwnerKind::Session,
    };
    let owner_session_id = auth.session().map(|session| session.session_id.clone());
    let actor_ref = auth.actor_ref();
    let field_source_kind = match auth {
        AuthContext::Admin => FieldSourceKind::Admin,
        AuthContext::Session(session) => match session.principal.kind {
            shiori_api::PrincipalKind::Ai => FieldSourceKind::Ai,
            shiori_api::PrincipalKind::Human => FieldSourceKind::Human,
        },
    };
    let field_source_kind_text = match field_source_kind {
        FieldSourceKind::Ai => "ai",
        FieldSourceKind::Human => "human",
        FieldSourceKind::Admin => "admin",
        _ => "admin",
    };
    let actor_ref_value = serde_json::to_value(&actor_ref)
        .map_err(|error| crate::storage::db::internal_error("actor encode", error))?;
    let adapter = match auth {
        AuthContext::Admin => Some("admin".to_string()),
        AuthContext::Session(session) => Some(session.adapter.clone()),
    };

    let prepared_timed = match raw.selection.as_ref() {
        Some(selection) if selection.scope == Some(SelectionScope::Timed) => {
            Some(prepare_timed_save_as(state, auth, &raw, selection)?)
        }
        _ => None,
    };

    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = crate::storage::store::check_idempotency(
            &tx,
            &principal,
            METHOD_SUBMIT,
            key,
            &hash,
            now,
        )?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok((replayed, true));
    }
    let delivery = match (&raw.delivery_id, raw.delivery_item_index) {
        (Some(delivery_id), Some(item_index)) => {
            let Some((status, item_count)) =
                crate::export::delivery_visibility_info(&tx, auth, delivery_id)?
            else {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            };
            if status != shiori_api::DeliveryStatus::Delivered {
                return Err(
                    ApiError::new(ErrorCode::Conflict, "delivery is not delivered")
                        .with_detail("reason", "delivery_not_delivered"),
                );
            }
            if item_index >= item_count {
                return Err(invalid(
                    "delivery_item_index is out of range",
                    "delivery_item_index",
                    "out_of_range",
                ));
            }
            Some((delivery_id.clone(), item_index))
        }
        (Some(_), None) => {
            return Err(invalid(
                "missing field `delivery_item_index`",
                "delivery_item_index",
                "missing_field",
            ));
        }
        (None, Some(_)) => {
            return Err(invalid(
                "missing field `delivery_id`",
                "delivery_id",
                "missing_field",
            ));
        }
        (None, None) => None,
    };

    let asset = assets::load_asset(&tx, &raw.asset_id)?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    assets::require_access_asset(&tx, auth, &asset)?;
    assets::require_access_placement(&tx, auth, &placement_path)?;
    match asset.lifecycle {
        shiori_api::LifecycleState::Active => {}
        shiori_api::LifecycleState::Trashed => {
            return Err(ApiError::new(ErrorCode::Conflict, "asset is not active")
                .with_detail("reason", "asset_not_active"));
        }
        shiori_api::LifecycleState::Purged => {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found")
                .with_detail("reason", "asset_purged"));
        }
    }
    let (version_id, bind_current) = match &raw.version_id {
        Some(version_id) => (version_id.clone(), false),
        None => {
            let Some(version_id) = asset.current_version_id.clone() else {
                return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
            };
            (version_id, true)
        }
    };
    let version = assets::load_version(&tx, &version_id)?
        .filter(|version| version.asset_id == raw.asset_id)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    if let Some(prepared) = &prepared_timed
        && prepared.plan.version_id != version_id
    {
        if bind_current {
            return Err(save_as_stale_error(&tx, &raw.asset_id, &version_id));
        }
        return Err(ApiError::new(
            ErrorCode::Internal,
            "timed selection was resolved against a different version",
        ));
    }
    let version_class = assets::asset_class_for_version(&tx, &version)?;
    let resolved_selection = resolve_save_as_selection(
        raw.selection.as_ref(),
        &version,
        version_class,
        prepared_timed.as_ref(),
    )?;
    if version_class != AssetClass::TimedMedia && version.frame_map.mode == FrameStructureMode::None
    {
        let mut error = ApiError::new(
            ErrorCode::UnsupportedType,
            "save_as is only supported for frame assets",
        )
        .with_detail("reason", "unsupported_asset_class")
        .with_detail("asset_class", assets::asset_class_as_str(version_class))
        .with_detail("capability", {
            let mut preview_via = "content.preview";
            if version_class == AssetClass::TimedMedia {
                preview_via = "previews.timed";
            }
            let mut capability = serde_json::json!({
                "supported": false,
                "asset_class": assets::asset_class_as_str(version_class),
                "preview_via": preview_via,
                "message": "non-frame assets cannot be materialized as frame sequences",
            });
            if let Some(stored) = crate::content::load_profile_view(&tx, &version.version_id)? {
                capability["format_id"] = serde_json::json!(stored.profile.format_id);
                capability["parse_state"] = serde_json::json!(stored.profile.parse_state.as_str());
            }
            capability
        });
        if let Some(capability) = error.details.get("capability").cloned() {
            error = error.with_detail("capability", capability);
        }
        return Err(error);
    }
    let selection_value = resolved_selection.selection_json();
    let selection_json = canonical_json_string(&selection_value)
        .map_err(|error| crate::storage::db::internal_error("selection canonical", error))?;
    let _ = selection_json;
    if !crate::assets::placement::is_root(&placement_path)
        && let Some(owner) =
            crate::assets::placement::find_active_placement_owner(&tx, &placement_path, None)?
    {
        return Err(crate::assets::placement::placement_conflict_error(
            &owner,
            &placement_path,
        ));
    }
    if let Some((delivery_id, item_index)) = &delivery {
        let Some((item_asset_id, item_version_id)) =
            crate::export::delivery_item_identity(&tx, delivery_id, *item_index)?
        else {
            return Err(invalid(
                "delivery_item_index is out of range",
                "delivery_item_index",
                "out_of_range",
            ));
        };
        if item_asset_id != raw.asset_id || item_version_id != version_id {
            return Err(invalid(
                "delivery item does not match the source asset and version",
                "delivery_item_index",
                "delivery_item_mismatch",
            ));
        }
        if let ResolvedSaveAsSelection::Timed { plan, .. } = &resolved_selection {
            verify_delivery_timed_spec_tx(&tx, delivery_id, *item_index, plan)?;
        }
    }
    let job_id = crate::jobs::new_job_id();
    let library_visible = owner_kind == JobOwnerKind::Admin;
    let plan_payload = json!({
        "source_asset_id": raw.asset_id,
        "source_version_id": version_id,
        "bind_current": bind_current,
        "selection": selection_value,
        "placement_path": placement_path,
        "metadata": provided_metadata_value,
        "metadata_provided": metadata_provided,
        "actor": {
            "field_source_kind": field_source_kind_text,
            "actor_ref": actor_ref_value,
            "session_id": actor_ref.session_id,
            "adapter": adapter,
        },
        "delivery_id": delivery.as_ref().map(|(id, _)| id.clone()),
        "delivery_item_index": delivery.as_ref().map(|(_, index)| *index),
    });
    crate::jobs::insert_job(
        &tx,
        &NewJob {
            job_id: job_id.clone(),
            kind: JobKind::SaveAs,
            owner_kind,
            owner_session_id: if library_visible {
                None
            } else {
                owner_session_id
            },
            library_visible,
            total: 1,
            payload: plan_payload,
            created_at: now_text.clone(),
        },
        &[crate::jobs::JobItemInput {
            index: 0,
            payload: json!({}),
        }],
    )?;
    let resource = format!("asset:{}", raw.asset_id);
    crate::storage::store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD_SUBMIT,
            Some(&resource),
            "ok",
            None,
            json!({
                "job_id": job_id,
                "source_version_id": version_id,
                "selection": selection_value,
                "placement": { "path": placement_path },
                "has_metadata": metadata_provided,
            }),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    let result = SaveAsSubmitResult {
        job_id: job_id.clone(),
        status: JobStatus::Queued,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
    if let Some(key) = idempotency_key {
        crate::storage::store::record_idempotency(
            &tx,
            &principal,
            METHOD_SUBMIT,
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
