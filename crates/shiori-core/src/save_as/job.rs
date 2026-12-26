//! The save-as job runner: commit, failure classification and cancellation.

use std::fs::{self};
use std::sync::Arc;

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};
use shiori_api::{
    ApiError, ErrorCode, FieldSource, FieldSourceKind, JobResult, MetadataChange, RelationKind,
    RelationRef, SaveAsJobResult, VersionOrigin,
};

use super::files::{
    BuiltSaveAsFiles, build_save_as_files, build_save_as_timed_files, classify_save_as_failure,
    save_as_derived_dir,
};
use super::job_payload::{
    SaveAsPlanPayload, parse_plan_payload, recheck_source_version, save_as_access_reason,
};
use super::params::METHOD_COMMIT;
use super::selection::ResolvedSaveAsSelection;
use crate::assets::{self};
use crate::jobs::ClaimedJob;
use crate::process::state::CoreState;
use crate::storage::canonical_json::canonical_json_string;
use crate::storage::time::now_rfc3339;

fn finalize_save_as_failure(
    state: &CoreState,
    job: &ClaimedJob,
    reason: &str,
    current: Option<Value>,
) -> Result<(), ApiError> {
    let mut error = crate::jobs::job_failed_error(&job.job_id, reason);
    if let Some(current) = current {
        error.details.insert("current".to_string(), current);
    }
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    let item_value = json!({ "ok": false, "error": error });
    crate::jobs::mark_item_failed(&tx, &job.job_id, 0, &item_value, &now_text)?;
    crate::jobs::finish_job(&tx, &job.job_id, None, Some(&error), &now_text)?;
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    let _ = fs::remove_dir_all(save_as_derived_dir(state.library.root(), &job.job_id));
    Ok(())
}

/// Closes any pending save_as item as failed (`job_cancelled`) and returns a
/// `SaveAsJobResult` summary only when the asset item already succeeded.
pub(crate) fn finalize_cancelled_save_as_job_tx(
    conn: &Connection,
    job_id: &str,
    now_text: &str,
) -> Result<Option<Value>, ApiError> {
    let cancel_error = crate::jobs::job_failed_error(job_id, "job_cancelled");
    crate::jobs::fail_pending_items_quiet(conn, job_id, now_text, |_index, _payload| {
        Ok(json!({ "ok": false, "error": cancel_error }))
    })?;
    let item: Option<(String, Option<String>)> = crate::storage::db::map_db(
        "save_as cancel result read",
        conn.query_row(
            "SELECT status, result_json FROM job_items
             WHERE job_id = ?1 AND item_index = 0",
            params![job_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional(),
    )?;
    let Some((status, result_json)) = item else {
        return Ok(None);
    };
    if status != "succeeded" {
        return Ok(None);
    }
    let Some(result_json) = result_json else {
        return Ok(None);
    };
    let Ok(result) = serde_json::from_str::<SaveAsJobResult>(&result_json) else {
        return Ok(None);
    };
    serde_json::to_value(JobResult::SaveAs(result))
        .map(Some)
        .map_err(|error| crate::storage::db::internal_error("job result encode", error))
}

fn insert_save_as_commit(
    tx: &Connection,
    state: &CoreState,
    job: &ClaimedJob,
    plan: &SaveAsPlanPayload,
    built: &BuiltSaveAsFiles,
) -> Result<Option<SaveAsJobResult>, ApiError> {
    let item_status: Option<String> = crate::storage::db::map_db(
        "save_as job item status",
        tx.query_row(
            "SELECT status FROM job_items WHERE job_id = ?1 AND item_index = 0",
            params![job.job_id],
            |row| row.get(0),
        )
        .optional(),
    )?;
    if item_status.as_deref() != Some("pending") {
        return Ok(None);
    }
    crate::assets::placement::validate_placement_path(&plan.placement_path, "placement.path")?;
    if !crate::assets::placement::is_root(&plan.placement_path)
        && let Some(owner) =
            crate::assets::placement::find_active_placement_owner(tx, &plan.placement_path, None)?
    {
        return Err(crate::assets::placement::placement_conflict_error(
            &owner,
            &plan.placement_path,
        ));
    }
    let now_text = now_rfc3339();
    let new_asset_id = uuid::Uuid::new_v4().to_string();
    let new_version_id = uuid::Uuid::new_v4().to_string();
    let mut final_metadata = plan.metadata.clone();
    final_metadata.collections.clear();
    final_metadata.relations = vec![RelationRef {
        kind: RelationKind::DerivedFrom,
        asset_id: plan.source_asset_id.clone(),
    }];
    crate::metadata::sort_relations(&mut final_metadata.relations);
    let field_source = FieldSource {
        kind: plan.actor.field_source_kind,
        principal_id: plan.actor.created_by.principal_id.clone(),
        session_id: plan.actor.session_id.clone(),
        adapter: plan.actor.adapter.clone(),
        written_at: now_text.clone(),
        based_on_version_id: Some(new_version_id.clone()),
        review_status: Some(crate::metadata::default_review_status(
            plan.actor.field_source_kind,
        )),
        reviewed_at: None,
        reviewer_id: None,
        policy: None,
        promotion_batch: None,
    };
    let source_json = serde_json::to_string(&field_source)
        .map_err(|error| crate::storage::db::internal_error("field source encode", error))?;
    let created_by_json = serde_json::to_string(&plan.actor.created_by)
        .map_err(|error| crate::storage::db::internal_error("created_by encode", error))?;
    let scenes_a = serde_json::to_string(&final_metadata.applicable_scenes)
        .map_err(|error| crate::storage::db::internal_error("scenes encode", error))?;
    let scenes_b = serde_json::to_string(&final_metadata.avoid_scenes)
        .map_err(|error| crate::storage::db::internal_error("scenes encode", error))?;
    let tags_json = serde_json::to_string(&final_metadata.tags)
        .map_err(|error| crate::storage::db::internal_error("tags encode", error))?;
    crate::storage::db::map_db(
        "save_as asset insert",
        tx.execute(
            "INSERT INTO assets(
                asset_id, asset_class, lifecycle, placement_path, current_version_id,
                metadata_revision, title, summary, description, category, series,
                applicable_scenes_json, avoid_scenes_json, notes, tags_json,
                created_at, updated_at, trashed_at, purge_after, purge_after_epoch,
                created_by_json
             ) VALUES (?1, ?2, 'active', ?15, ?3, 1, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,
                       ?13, ?13, NULL, NULL, NULL, ?14)",
            params![
                new_asset_id,
                assets::asset_class_as_str(built.asset_class),
                new_version_id,
                final_metadata.title,
                final_metadata.summary,
                final_metadata.description,
                final_metadata.category,
                final_metadata.series,
                scenes_a,
                scenes_b,
                final_metadata.notes,
                tags_json,
                now_text,
                created_by_json,
                plan.placement_path,
            ],
        ),
    )?;
    assets::insert_version_row(
        tx,
        &new_version_id,
        &new_asset_id,
        1,
        VersionOrigin::Import,
        &now_text,
        &plan.actor.created_by,
        &built.file_refs,
        &built.technical_facts,
        &built.frame_map,
        &built.sequences,
        built.default_sequence.as_deref(),
        &built.summary,
    )?;
    for file_ref in &built.file_refs {
        assets::ensure_blob_row(tx, &file_ref.blob_sha256, file_ref.size_bytes, &now_text)?;
    }
    crate::access::rights::seed_for_new_asset(tx, &new_asset_id, &now_text)?;
    for field in crate::metadata::METADATA_FIELD_ORDER {
        if crate::metadata::field_value_json(&final_metadata, field).is_some() {
            crate::storage::db::map_db(
                "save_as field source insert",
                tx.execute(
                    "INSERT INTO metadata_field_sources(asset_id, field, source_json)
                     VALUES (?1, ?2, ?3)",
                    params![new_asset_id, field, source_json],
                ),
            )?;
        }
    }
    let changes: Vec<MetadataChange> = if plan.metadata_provided {
        crate::metadata::initial_history_changes(&plan.metadata)
    } else {
        Vec::new()
    };
    let changes_json = serde_json::to_string(&changes)
        .map_err(|error| crate::storage::db::internal_error("history changes encode", error))?;
    crate::storage::db::map_db(
        "save_as history insert",
        tx.execute(
            "INSERT INTO metadata_history(asset_id, revision, at, source_json, changes_json)
             VALUES (?1, 1, ?2, ?3, ?4)",
            params![new_asset_id, now_text, source_json, changes_json],
        ),
    )?;
    crate::storage::db::map_db(
        "save_as derived_from relation insert",
        tx.execute(
            "INSERT INTO asset_relations(asset_id, kind, target_asset_id, source_json)
             VALUES (?1, 'derived_from', ?2, ?3)",
            params![new_asset_id, plan.source_asset_id, source_json],
        ),
    )?;
    let committed_selection = built
        .derivation_selection
        .clone()
        .unwrap_or_else(|| plan.selection.clone());
    let selection_json = canonical_json_string(&committed_selection)
        .map_err(|error| crate::storage::db::internal_error("selection canonical", error))?;
    let (processor_id, processor_version, params_value) = match &built.derivation_processor {
        Some((id, version, params)) => (id.clone(), version.clone(), params.clone()),
        None => (
            shiori_api::SAVE_AS_PROCESSOR_ID.to_string(),
            shiori_api::SAVE_AS_PROCESSOR_VERSION.to_string(),
            json!({ "format": "png" }),
        ),
    };
    let params_json = canonical_json_string(&params_value)
        .map_err(|error| crate::storage::db::internal_error("save_as params canonical", error))?;
    crate::storage::db::map_db(
        "save_as derivation insert",
        tx.execute(
            "INSERT INTO asset_derivations(
                child_asset_id, source_asset_id, source_version_id, selection_json,
                processor_id, processor_version, params_json, source_delivery_id,
                source_delivery_item_index, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                new_asset_id,
                plan.source_asset_id,
                plan.source_version_id,
                selection_json,
                processor_id,
                processor_version,
                params_json,
                plan.delivery_id,
                plan.delivery_item_index.map(|index| index as i64),
                now_text,
            ],
        ),
    )?;
    let frame_count = built.frame_map.frames.len() as u32;
    let file_count = built.file_refs.len() as u32;
    let result = SaveAsJobResult {
        asset_id: new_asset_id.clone(),
        version_id: new_version_id.clone(),
        asset_class: built.asset_class,
        source_asset_id: plan.source_asset_id.clone(),
        source_version_id: plan.source_version_id.clone(),
        frame_count,
        file_count,
        created_blob_count: built.created_blob_count,
        total_bytes: built.total_bytes,
    };
    crate::storage::store::insert_outbox(
        tx,
        "derived.version_stats",
        &json!({ "asset_id": new_asset_id, "version_id": new_version_id }),
        &now_text,
    )
    .map_err(|error| crate::storage::db::internal_error("outbox insert", error))?;
    crate::storage::store::insert_outbox(
        tx,
        "derived.preview",
        &json!({ "asset_id": new_asset_id, "version_id": new_version_id }),
        &now_text,
    )
    .map_err(|error| crate::storage::db::internal_error("outbox insert", error))?;
    crate::storage::store::insert_outbox(
        tx,
        "derived.metadata_stats",
        &json!({ "asset_id": new_asset_id, "metadata_revision": 1 }),
        &now_text,
    )
    .map_err(|error| crate::storage::db::internal_error("outbox insert", error))?;
    crate::analysis::on_version_created_tx(tx, &new_asset_id, &new_version_id, &now_text)?;
    let event_actor = json!({
        "principal_kind": match plan.actor.field_source_kind {
            FieldSourceKind::Ai => "ai",
            FieldSourceKind::Human => "human",
            FieldSourceKind::Admin => "human",
            FieldSourceKind::Import => "human",
            FieldSourceKind::System => "system",
        },
        "principal_id": plan.actor.created_by.principal_id,
        "session_id": plan.actor.session_id,
        "adapter": plan.actor.adapter,
    });
    crate::storage::store::insert_event(
        tx,
        "asset.created",
        &now_text,
        &json!({
            "asset_id": new_asset_id,
            "version_id": new_version_id,
            "asset_class": assets::asset_class_as_str(built.asset_class),
            "source_asset_id": plan.source_asset_id,
            "source_version_id": plan.source_version_id,
            "actor": event_actor,
        }),
    )
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    crate::storage::store::bump_index_generation(tx)?;
    let resource = format!("asset:{new_asset_id}");
    let principal_kind = match plan.actor.field_source_kind {
        FieldSourceKind::Ai => "ai",
        FieldSourceKind::Human => "human",
        FieldSourceKind::Admin => "human",
        _ => "human",
    };
    let mut detail = Map::new();
    detail.insert("job_id".to_string(), Value::String(job.job_id.clone()));
    detail.insert(
        "source_asset_id".to_string(),
        Value::String(plan.source_asset_id.clone()),
    );
    detail.insert(
        "source_version_id".to_string(),
        Value::String(plan.source_version_id.clone()),
    );
    detail.insert(
        "version_id".to_string(),
        Value::String(new_version_id.clone()),
    );
    detail.insert("selection".to_string(), committed_selection);
    detail.insert("frame_count".to_string(), json!(frame_count));
    detail.insert("file_count".to_string(), json!(file_count));
    detail.insert(
        "created_blob_count".to_string(),
        json!(built.created_blob_count),
    );
    if let Some(delivery_id) = &plan.delivery_id {
        detail.insert(
            "source_delivery_id".to_string(),
            Value::String(delivery_id.clone()),
        );
    }
    if let Some(item_index) = plan.delivery_item_index {
        detail.insert("source_delivery_item_index".to_string(), json!(item_index));
    }
    crate::storage::store::insert_audit(
        tx,
        &crate::storage::store::AuditRecord {
            at: &now_text,
            principal_kind: Some(principal_kind),
            principal_id: plan.actor.created_by.principal_id.as_deref(),
            session_id: plan.actor.session_id.as_deref(),
            adapter: plan.actor.adapter.as_deref(),
            request_id: Some(&job.job_id),
            command: METHOD_COMMIT,
            resource: Some(&resource),
            result: "ok",
            error_code: None,
            detail: Value::Object(detail),
        },
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    let item_result_value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("job item result encode", error))?;
    crate::jobs::mark_item_succeeded(
        tx,
        &job.job_id,
        0,
        Some(&new_asset_id),
        &item_result_value,
        &now_text,
    )?;
    let job_result_value = serde_json::to_value(JobResult::SaveAs(result.clone()))
        .map_err(|error| crate::storage::db::internal_error("job result encode", error))?;
    crate::jobs::finish_job(tx, &job.job_id, Some(&job_result_value), None, &now_text)?;
    let _ = state;
    Ok(Some(result))
}

fn run_save_as_job_inner(state: &CoreState, job: &ClaimedJob) -> Result<Value, ApiError> {
    if crate::jobs::is_cancel_requested(state, &job.job_id) {
        let _ = fs::remove_dir_all(save_as_derived_dir(state.library.root(), &job.job_id));
        return Err(crate::jobs::job_cancelled_error(&job.job_id));
    }
    let plan = parse_plan_payload(job)?;
    let _ = fs::remove_dir_all(save_as_derived_dir(state.library.root(), &job.job_id));
    let access_reason = {
        let conn = state.db.lock();
        save_as_access_reason(
            &conn,
            &plan.actor,
            &plan.source_asset_id,
            &plan.placement_path,
        )?
    };
    if let Some(reason) = access_reason {
        finalize_save_as_failure(state, job, &reason, None)?;
        return Ok(Value::Null);
    }
    let version = {
        let conn = state.db.lock();
        match recheck_source_version(
            &conn,
            &plan.source_asset_id,
            &plan.source_version_id,
            plan.bind_current,
        ) {
            Ok(version) => version,
            Err(error) => {
                if let Some((reason, current)) = classify_save_as_failure(&error) {
                    finalize_save_as_failure(state, job, &reason, current)?;
                    return Ok(Value::Null);
                }
                return Err(error);
            }
        }
    };
    let selection = match ResolvedSaveAsSelection::from_stored_value(&plan.selection, &version) {
        Ok(selection) => selection,
        Err(error) => {
            return Err(error);
        }
    };
    let built_result = match &selection {
        ResolvedSaveAsSelection::Timed {
            plan: timed_plan,
            timing,
        } => build_save_as_timed_files(
            state,
            job,
            &version,
            timed_plan,
            timing,
            plan.delivery_id.as_deref(),
            plan.delivery_item_index,
        ),
        _ => build_save_as_files(state, job, &version, &selection),
    };
    let built = match built_result {
        Ok(built) => {
            let _ = built.placed_blobs.len();
            built
        }
        Err(error) => {
            if let Some((reason, current)) = classify_save_as_failure(&error) {
                finalize_save_as_failure(state, job, &reason, current)?;
                return Ok(Value::Null);
            }
            return Err(error);
        }
    };
    let access_reason = {
        let conn = state.db.lock();
        save_as_access_reason(
            &conn,
            &plan.actor,
            &plan.source_asset_id,
            &plan.placement_path,
        )?
    };
    if let Some(reason) = access_reason {
        drop(built);
        let _ = fs::remove_dir_all(save_as_derived_dir(state.library.root(), &job.job_id));
        finalize_save_as_failure(state, job, &reason, None)?;
        return Ok(Value::Null);
    }
    let commit_result: Result<Option<SaveAsJobResult>, ApiError> = (|| {
        if crate::jobs::is_cancel_requested(state, &job.job_id) {
            return Err(crate::jobs::job_cancelled_error(&job.job_id));
        }
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        recheck_source_version(
            &tx,
            &plan.source_asset_id,
            &plan.source_version_id,
            plan.bind_current,
        )?;
        let result = insert_save_as_commit(&tx, state, job, &plan, &built)?;
        crate::process::fault::trigger("tx.after_authority_writes_before_commit");
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        drop(conn);
        Ok(result)
    })();
    match commit_result {
        Ok(Some(_)) => {
            drop(built);
            let _ = fs::remove_dir_all(save_as_derived_dir(state.library.root(), &job.job_id));
            crate::process::fault::trigger("response.after_commit_before_send");
            Ok(Value::Null)
        }
        Ok(None) => {
            drop(built);
            let _ = fs::remove_dir_all(save_as_derived_dir(state.library.root(), &job.job_id));
            Ok(Value::Null)
        }
        Err(error) => {
            drop(built);
            let _ = fs::remove_dir_all(save_as_derived_dir(state.library.root(), &job.job_id));
            if let Some((reason, current)) = classify_save_as_failure(&error) {
                let current = if reason == "placement_conflict" && current.is_none() {
                    Some(json!({
                        "current_asset_id": error.details.get("current_asset_id"),
                        "placement": error.details.get("placement"),
                    }))
                } else {
                    current
                };
                finalize_save_as_failure(state, job, &reason, current)?;
                return Ok(Value::Null);
            }
            Err(error)
        }
    }
}

pub(super) fn run_save_as_job(state: &CoreState, job: &ClaimedJob) -> Result<Value, ApiError> {
    match run_save_as_job_inner(state, job) {
        Ok(value) => Ok(value),
        Err(error)
            if error.code == ErrorCode::Internal
                && job.attempts >= 3
                && !crate::jobs::is_cancel_requested(state, &job.job_id) =>
        {
            finalize_save_as_failure(state, job, "internal", None)?;
            Ok(Value::Null)
        }
        Err(error) => Err(error),
    }
}

pub struct SaveAsRunner;

pub fn register_default_runner() {
    crate::jobs::register_runner(Arc::new(SaveAsRunner));
}
