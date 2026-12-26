//! `assets.restore_version` as a new `restore` version.

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetClass, FileRole, FrameMapView, FrameStructureMode,
    IDEMPOTENCY_RETENTION_SECONDS, LifecycleState, PlannedVersion, RestoreVersionParams,
    RestoreVersionResult, RestoreVersionStatus, VersionOrigin,
};

use super::names::asset_class_as_str;
use super::persist::{ensure_blob_row, insert_version_row};
use super::rows::{VersionRow, load_asset, load_version};
use super::{asset_not_active_error, not_found_error, require_access_asset, stale_version_error};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

// ---------------------------------------------------------------------------
// assets.restore_version
// ---------------------------------------------------------------------------
pub(crate) fn restore_version(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match restore_version_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

pub(crate) fn asset_class_for_frame_map(frame_map: &FrameMapView) -> AssetClass {
    match frame_map.mode {
        FrameStructureMode::Single => AssetClass::StaticImage,
        FrameStructureMode::None => AssetClass::Opaque,
        _ => AssetClass::FrameSequence,
    }
}

/// Resolves the asset class of an immutable version. Frame mappings remain
/// authoritative for frame assets; non-frame versions use their content
/// profile when present and otherwise their primary file identity so restoring
/// or exporting a historical version does not collapse timed/document/bundle
/// versions into `opaque`.
pub(crate) fn asset_class_for_version(
    conn: &Connection,
    version: &VersionRow,
) -> Result<AssetClass, ApiError> {
    if version.frame_map.mode != FrameStructureMode::None {
        return Ok(asset_class_for_frame_map(&version.frame_map));
    }
    if let Some(stored) = crate::content::load_profile_view(conn, &version.version_id)?
        && let Some(class) = crate::content::asset_class_for_format_id(&stored.profile.format_id)
    {
        return Ok(class);
    }
    let class = version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == FileRole::Primary)
        .map(|file_ref| {
            crate::content::asset_class_for_file_ref(
                &file_ref.name,
                file_ref.relative_path.as_deref(),
                &file_ref.mime,
            )
        })
        .unwrap_or(AssetClass::Opaque);
    Ok(class)
}

fn restore_version_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "assets.restore_version";
    crate::process::params::check_known_keys(
        values,
        &["asset_id", "expected_version", "version_id", "dry_run"],
        "restore_version params",
    )?;
    let parsed: RestoreVersionParams = crate::process::params::deserialize(values)?;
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
    if parsed.version_id.is_empty() {
        return Err(
            crate::process::params::invalid_params("version_id must not be empty")
                .with_detail("field", "version_id")
                .with_detail("reason", "invalid_value"),
        );
    }
    let dry_run = parsed.dry_run.unwrap_or(false);
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);

    let (current_version_id, target_version, target_asset_class) = {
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
        let Some(asset) = load_asset(&tx, &parsed.asset_id)? else {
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
        let Some(target) = load_version(&tx, &parsed.version_id)? else {
            return Err(not_found_error());
        };
        if target.asset_id != asset.asset_id {
            return Err(not_found_error());
        }
        let target_asset_class = asset_class_for_version(&tx, &target)?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        (current_version_id, target, target_asset_class)
    };
    let changed = current_version_id != target_version.version_id;

    if dry_run {
        let (status, plan) = if changed {
            (
                RestoreVersionStatus::WouldRestore,
                Some(PlannedVersion {
                    asset_class: target_asset_class,
                    technical_facts: target_version.technical_facts.clone(),
                    file_refs: target_version.file_refs.clone(),
                    frame_map: target_version.frame_map.clone(),
                    sequences: target_version.sequences.clone(),
                    frame_structure_summary: target_version.summary.clone(),
                }),
            )
        } else {
            (RestoreVersionStatus::WouldUnchanged, None)
        };
        let result = RestoreVersionResult {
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
            restored_from_version_id: target_version.version_id,
            warnings: Vec::new(),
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
    let Some(target) = load_version(&tx, &parsed.version_id)? else {
        return Err(not_found_error());
    };
    if target.asset_id != asset.asset_id {
        return Err(not_found_error());
    }
    if persisted_current == target.version_id {
        let result = RestoreVersionResult {
            asset_id: parsed.asset_id,
            dry_run: false,
            applied: false,
            changed: false,
            status: RestoreVersionStatus::Unchanged,
            previous_version_id: persisted_current.clone(),
            current_version_id: persisted_current,
            new_version_id: None,
            version: None,
            plan: None,
            restored_from_version_id: target.version_id,
            warnings: Vec::new(),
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
    let asset_class = asset_class_for_version(&tx, &target)?;
    insert_version_row(
        &tx,
        &version_id,
        &parsed.asset_id,
        version_number,
        VersionOrigin::Restore,
        &now_text,
        &created_by,
        &target.file_refs,
        &target.technical_facts,
        &target.frame_map,
        &target.sequences,
        target.default_sequence.as_deref(),
        &target.summary,
    )?;
    for file_ref in &target.file_refs {
        ensure_blob_row(&tx, &file_ref.blob_sha256, file_ref.size_bytes, &now_text)?;
    }
    crate::storage::db::map_db(
        "asset current version update",
        tx.execute(
            "UPDATE assets
             SET asset_class = ?1, current_version_id = ?2, updated_at = ?3
             WHERE asset_id = ?4",
            params![
                asset_class_as_str(asset_class),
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
        origin: VersionOrigin::Restore,
        created_at: now_text.clone(),
        created_by,
        file_refs: target.file_refs.clone(),
        technical_facts: target.technical_facts.clone(),
        frame_map: target.frame_map.clone(),
        sequences: target.sequences.clone(),
        default_sequence: target.default_sequence.clone(),
        summary: target.summary.clone(),
    }
    .view();
    let resource = format!("asset:{}", parsed.asset_id);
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
                "restored_from_version_id": target.version_id,
                "version_id": version_id,
                "version_number": version_number,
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
            "origin": "restore",
            "restored_from_version_id": target.version_id,
            "actor": auth.event_actor(),
        }),
    )
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    crate::storage::store::bump_index_generation(&tx)?;
    let result = RestoreVersionResult {
        asset_id: parsed.asset_id.clone(),
        dry_run: false,
        applied: true,
        changed: true,
        status: RestoreVersionStatus::Restored,
        previous_version_id: persisted_current,
        current_version_id: version_id.clone(),
        new_version_id: Some(version_id),
        version: Some(version_view),
        plan: None,
        restored_from_version_id: target.version_id,
        warnings: Vec::new(),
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
