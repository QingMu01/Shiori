//! Frame structure diffs and `assets.set_frame_structure`.

use rusqlite::params;
use serde_json::{Value, json};
use shiori_api::{
    ApiError, FileRole, FrameMapView, FrameStructureDiff, FrameStructureFrameChange,
    FrameStructureSequenceChange, IDEMPOTENCY_RETENTION_SECONDS, LifecycleState, PlannedVersion,
    SequenceView, SetFrameStructureParams, SetFrameStructureResult, SetFrameStructureStatus,
    VersionOrigin,
};

use super::names::asset_class_as_str;
use super::persist::insert_version_row;
use super::rows::{VersionRow, load_asset, load_version};
use super::{asset_not_active_error, not_found_error, require_access_asset, stale_version_error};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

// ---------------------------------------------------------------------------
// Frame structure diff and assets.set_frame_structure
// ---------------------------------------------------------------------------
pub(crate) fn compute_frame_structure_diff(
    old_map: &FrameMapView,
    old_sequences: &[SequenceView],
    new_map: &FrameMapView,
    new_sequences: &[SequenceView],
) -> FrameStructureDiff {
    use std::collections::{BTreeMap, BTreeSet};
    let old_frames: BTreeMap<&str, &shiori_api::FrameView> = old_map
        .frames
        .iter()
        .map(|frame| (frame.key.as_str(), frame))
        .collect();
    let new_frames: BTreeMap<&str, &shiori_api::FrameView> = new_map
        .frames
        .iter()
        .map(|frame| (frame.key.as_str(), frame))
        .collect();
    let mut all_frame_keys: BTreeSet<&str> = BTreeSet::new();
    all_frame_keys.extend(old_frames.keys().copied());
    all_frame_keys.extend(new_frames.keys().copied());
    let mut frame_keys_added = Vec::new();
    let mut frame_keys_removed = Vec::new();
    let mut frames_changed = Vec::new();
    for key in &all_frame_keys {
        match (old_frames.get(key), new_frames.get(key)) {
            (None, Some(_)) => frame_keys_added.push((*key).to_string()),
            (Some(_), None) => frame_keys_removed.push((*key).to_string()),
            (Some(old), Some(new)) => {
                let mut fields = Vec::new();
                if old.source_file != new.source_file
                    || old.source_file_ordinal != new.source_file_ordinal
                {
                    fields.push("source_file".to_string());
                }
                if old.rect != new.rect {
                    fields.push("rect".to_string());
                }
                if old.empty != new.empty {
                    fields.push("empty".to_string());
                }
                if old.rotated != new.rotated {
                    fields.push("rotated".to_string());
                }
                if old.trim != new.trim {
                    fields.push("trim".to_string());
                }
                if old.source_size != new.source_size {
                    fields.push("source_size".to_string());
                }
                if old.pivot != new.pivot {
                    fields.push("pivot".to_string());
                }
                if !fields.is_empty() {
                    frames_changed.push(FrameStructureFrameChange {
                        frame_key: (*key).to_string(),
                        fields,
                    });
                }
            }
            (None, None) => {}
        }
    }
    let old_order: Vec<&str> = old_map
        .frames
        .iter()
        .map(|frame| frame.key.as_str())
        .filter(|key| new_frames.contains_key(key))
        .collect();
    let new_order: Vec<&str> = new_map
        .frames
        .iter()
        .map(|frame| frame.key.as_str())
        .filter(|key| old_frames.contains_key(key))
        .collect();
    let frames_reordered = old_order != new_order;

    let old_seqs: BTreeMap<&str, &SequenceView> = old_sequences
        .iter()
        .map(|sequence| (sequence.name.as_str(), sequence))
        .collect();
    let new_seqs: BTreeMap<&str, &SequenceView> = new_sequences
        .iter()
        .map(|sequence| (sequence.name.as_str(), sequence))
        .collect();
    let mut all_seq_names: BTreeSet<&str> = BTreeSet::new();
    all_seq_names.extend(old_seqs.keys().copied());
    all_seq_names.extend(new_seqs.keys().copied());
    let mut sequences_added = Vec::new();
    let mut sequences_removed = Vec::new();
    let mut sequences_changed = Vec::new();
    for name in &all_seq_names {
        match (old_seqs.get(name), new_seqs.get(name)) {
            (None, Some(_)) => sequences_added.push((*name).to_string()),
            (Some(_), None) => sequences_removed.push((*name).to_string()),
            (Some(old), Some(new)) => {
                let mut fields = Vec::new();
                if old.frames != new.frames {
                    fields.push("frames".to_string());
                }
                if old.fps != new.fps {
                    fields.push("fps".to_string());
                }
                if old.frame_durations_ms != new.frame_durations_ms {
                    fields.push("frame_durations_ms".to_string());
                }
                if old.loop_play != new.loop_play {
                    fields.push("loop".to_string());
                }
                if old.pivot != new.pivot {
                    fields.push("pivot".to_string());
                }
                if !fields.is_empty() {
                    sequences_changed.push(FrameStructureSequenceChange {
                        name: (*name).to_string(),
                        fields,
                    });
                }
            }
            (None, None) => {}
        }
    }
    let mode_changed = old_map.mode != new_map.mode;
    let grid_changed = old_map.grid != new_map.grid;
    let changed = mode_changed
        || grid_changed
        || !frame_keys_added.is_empty()
        || !frame_keys_removed.is_empty()
        || !frames_changed.is_empty()
        || frames_reordered
        || !sequences_added.is_empty()
        || !sequences_removed.is_empty()
        || !sequences_changed.is_empty();
    FrameStructureDiff {
        changed,
        mode_changed,
        grid_changed,
        frame_keys_added,
        frame_keys_removed,
        frames_changed,
        frames_reordered,
        sequences_added,
        sequences_removed,
        sequences_changed,
    }
}

pub(crate) fn version_file_infos(
    state: &CoreState,
    version: &VersionRow,
) -> Result<Vec<crate::assets::frames::SourceFileInfo>, ApiError> {
    let mut infos = Vec::with_capacity(version.file_refs.len());
    for file_ref in &version.file_refs {
        let (width, height) = if let Some(facts) = &file_ref.technical_facts {
            (facts.source_width, facts.source_height)
        } else if file_ref.role == FileRole::Primary && file_ref.ordinal == 0 {
            (
                version.technical_facts.source_width,
                version.technical_facts.source_height,
            )
        } else {
            let path = crate::storage::blob::blob_path(state.library.root(), &file_ref.blob_sha256);
            let decoded = crate::preview::media::decode_blob_image(&path)?;
            (decoded.width, decoded.height)
        };
        infos.push(crate::assets::frames::SourceFileInfo {
            role: file_ref.role,
            ordinal: file_ref.ordinal,
            width,
            height,
        });
    }
    Ok(infos)
}

pub(crate) fn set_frame_structure(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match set_frame_structure_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn set_frame_structure_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "assets.set_frame_structure";
    crate::process::params::check_known_keys(
        values,
        &["asset_id", "expected_version", "frame_structure", "dry_run"],
        "set_frame_structure params",
    )?;
    let parsed: SetFrameStructureParams = crate::process::params::deserialize(values)?;
    if parsed.asset_id.is_empty() {
        return Err(
            crate::process::params::invalid_params("asset_id must not be empty")
                .with_detail("field", "asset_id")
                .with_detail("reason", "invalid_value"),
        );
    }
    if parsed.expected_version.is_empty() {
        return Err(
            crate::process::params::invalid_params("expected_version must not be empty")
                .with_detail("field", "expected_version")
                .with_detail("reason", "invalid_value"),
        );
    }
    let dry_run = parsed.dry_run.unwrap_or(false);
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);

    let (current_version_id, current_version) = {
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        if !dry_run
            && let Some(key) = idempotency_key
            && let Some(replayed) =
                crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
        {
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            return Ok(replayed);
        }
        let asset = load_asset(&tx, &parsed.asset_id)?;
        let Some(asset) = asset else {
            return Err(not_found_error());
        };
        require_access_asset(&tx, auth, &asset)?;
        match asset.lifecycle {
            LifecycleState::Purged => {
                return Err(not_found_error().with_detail("reason", "asset_purged"));
            }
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
        let version = load_version(&tx, &current_version_id)?.ok_or_else(not_found_error)?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        (current_version_id, version)
    };

    let file_infos = version_file_infos(state, &current_version)?;
    let normalized = crate::assets::frames::normalize_frame_structure_with_files(
        &parsed.frame_structure,
        &file_infos,
    )?;
    let diff = compute_frame_structure_diff(
        &current_version.frame_map,
        &current_version.sequences,
        &normalized.frame_map,
        &normalized.sequences,
    );
    let changed = diff.changed;

    if dry_run {
        let (status, plan) = if changed {
            (
                SetFrameStructureStatus::WouldUpdate,
                Some(PlannedVersion {
                    asset_class: normalized.asset_class,
                    technical_facts: current_version.technical_facts.clone(),
                    file_refs: current_version.file_refs.clone(),
                    frame_map: normalized.frame_map,
                    sequences: normalized.sequences,
                    frame_structure_summary: normalized.summary,
                }),
            )
        } else {
            (SetFrameStructureStatus::WouldUnchanged, None)
        };
        let result = SetFrameStructureResult {
            asset_id: parsed.asset_id,
            dry_run: true,
            applied: false,
            changed,
            status,
            previous_version_id: current_version_id.clone(),
            current_version_id,
            new_version_id: None,
            version: None,
            plan,
            diff,
            warnings: normalized.warnings,
        };
        return serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error));
    }

    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let asset = load_asset(&tx, &parsed.asset_id)?;
    match &asset {
        None => return Err(not_found_error()),
        Some(asset) if asset.lifecycle == LifecycleState::Purged => {
            return Err(not_found_error().with_detail("reason", "asset_purged"));
        }
        Some(asset) if asset.lifecycle == LifecycleState::Trashed => {
            return Err(asset_not_active_error());
        }
        Some(_) => {}
    }
    let asset = asset.ok_or_else(not_found_error)?;
    let persisted_current = asset
        .current_version_id
        .clone()
        .ok_or_else(not_found_error)?;
    if persisted_current != parsed.expected_version {
        return Err(stale_version_error(
            &tx,
            &asset.asset_id,
            &persisted_current,
        ));
    }
    if !changed {
        let result = SetFrameStructureResult {
            asset_id: parsed.asset_id,
            dry_run: false,
            applied: false,
            changed: false,
            status: SetFrameStructureStatus::Unchanged,
            previous_version_id: persisted_current.clone(),
            current_version_id: persisted_current,
            new_version_id: None,
            version: None,
            plan: None,
            diff,
            warnings: normalized.warnings,
        };
        let value = serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
        let mut wrote = false;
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
            wrote = true;
        }
        if wrote {
            crate::process::fault::trigger("tx.after_authority_writes_before_commit");
            crate::storage::db::map_db("transaction commit", tx.commit())?;
        } else {
            drop(tx);
        }
        return Ok(value);
    }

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
    let file_refs = current_version.file_refs.clone();
    let technical_facts = current_version.technical_facts.clone();
    insert_version_row(
        &tx,
        &version_id,
        &parsed.asset_id,
        version_number,
        VersionOrigin::StructureUpdate,
        &now_text,
        &created_by,
        &file_refs,
        &technical_facts,
        &normalized.frame_map,
        &normalized.sequences,
        normalized.default_sequence.as_deref(),
        &normalized.summary,
    )?;
    crate::storage::db::map_db(
        "asset current version update",
        tx.execute(
            "UPDATE assets
             SET asset_class = ?1, current_version_id = ?2, updated_at = ?3
             WHERE asset_id = ?4",
            params![
                asset_class_as_str(normalized.asset_class),
                version_id,
                now_text,
                parsed.asset_id
            ],
        ),
    )?;
    let asset = load_asset(&tx, &parsed.asset_id)?.ok_or_else(not_found_error)?;
    require_access_asset(&tx, auth, &asset)?;
    crate::metadata::commands::invalidate_on_version_change_tx(
        &tx,
        &asset,
        &version_id,
        &now_text,
    )?;
    let version_view = VersionRow {
        version_id: version_id.clone(),
        asset_id: parsed.asset_id.clone(),
        version_number,
        origin: VersionOrigin::StructureUpdate,
        created_at: now_text.clone(),
        created_by,
        file_refs,
        technical_facts,
        frame_map: normalized.frame_map.clone(),
        sequences: normalized.sequences.clone(),
        default_sequence: normalized.default_sequence.clone(),
        summary: normalized.summary.clone(),
    }
    .view();
    let resource = format!("asset:{}", parsed.asset_id);
    let diff_value = serde_json::to_value(&diff)
        .map_err(|error| crate::storage::db::internal_error("diff encode", error))?;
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
                "previous_version_id": persisted_current,
                "version_id": version_id,
                "version_number": version_number,
                "slot_count": normalized.summary.slot_count,
                "empty_slot_count": normalized.summary.empty_slot_count,
                "playback_frame_count": normalized.summary.playback_frame_count,
                "asset_class": asset_class_as_str(normalized.asset_class),
                "diff": diff_value,
                "diff_changed": changed,
            }),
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
            "origin": "structure_update",
            "actor": auth.event_actor(),
        }),
    )
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    crate::storage::store::bump_index_generation(&tx)?;
    let result = SetFrameStructureResult {
        asset_id: parsed.asset_id.clone(),
        dry_run: false,
        applied: true,
        changed: true,
        status: SetFrameStructureStatus::Updated,
        previous_version_id: persisted_current,
        current_version_id: version_id.clone(),
        new_version_id: Some(version_id),
        version: Some(version_view),
        plan: None,
        diff,
        warnings: normalized.warnings,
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
    Ok(value)
}
