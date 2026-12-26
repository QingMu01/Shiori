//! `admin.transfer.export` with idempotent replay.

use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, IDEMPOTENCY_RETENTION_SECONDS, LifecycleState, TransferExportParams,
    TransferExportResult,
};

use super::manifest::TransferManifest;
use super::package_export::{
    PackageCleanupGuard, build_export_snapshot, manifest_digest, verify_source_blobs,
};
use super::package_verify::{manifest_source_changes, publish_package, read_verified_package};
use super::paths::validate_package_dir_path;
use super::receipts::{ReceiptRow, insert_receipt, load_receipt};
use super::{conflict, not_found, validate_id, validate_transfer_id};
use crate::assets::{self};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

// ---------------------------------------------------------------------------
// admin.transfer.export
// ---------------------------------------------------------------------------
pub(crate) fn export(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match export_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn export_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.transfer.export";
    crate::process::params::check_known_keys(
        values,
        &[
            "transfer_id",
            "asset_id",
            "target_library_id",
            "package_dir",
        ],
        "transfer export params",
    )?;
    let parsed: TransferExportParams = crate::process::params::deserialize(values)?;
    let transfer_id = validate_transfer_id(&parsed.transfer_id, "transfer_id")?;
    let asset_id = validate_id(&parsed.asset_id, "asset_id")?;
    let target_library_id = validate_id(&parsed.target_library_id, "target_library_id")?;
    if target_library_id == state.library_id() {
        return Err(conflict(
            "same_library",
            "source and target library must be different",
        ));
    }
    let source_library_id = state.library_id().to_string();
    let (package_path, existed) = validate_package_dir_path(state, &parsed.package_dir, false)?;
    let package_dir_text = package_path.to_string_lossy().into_owned();

    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);

    // An existing export receipt is the strongest idempotency signal.
    let existing_receipt = {
        let conn = state.db.lock();
        load_receipt(&conn, &transfer_id, "export")?
    };
    if let Some(receipt) = existing_receipt {
        return replay_export(
            state,
            &receipt,
            &transfer_id,
            &asset_id,
            &target_library_id,
            &package_path,
            &package_dir_text,
        );
    }

    // Reuse or reject a pre-existing package directory. Every verification
    // failure on an existing directory is a stable package_dir_conflict.
    let mut cleanup_guard: Option<PackageCleanupGuard> = None;
    let mut reused_manifest: Option<(TransferManifest, BTreeMap<String, u64>)> = None;
    if existed {
        let (manifest, blobs) = read_verified_package(&package_path).map_err(|error| {
            let existing_reason = error
                .details
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("manifest_invalid")
                .to_string();
            conflict(
                "package_dir_conflict",
                "existing package_dir is not a valid verified package",
            )
            .with_detail("existing_reason", existing_reason)
            .with_detail("existing_message", error.message.clone())
            .with_detail(
                "existing_details",
                Value::Object(error.details.into_iter().collect()),
            )
        })?;
        if manifest.transfer_id != transfer_id
            || manifest.asset_id != asset_id
            || manifest.source_library_id != source_library_id
            || manifest.target_library_id != target_library_id
        {
            return Err(conflict(
                "package_dir_conflict",
                "existing package_dir belongs to a different transfer",
            )
            .with_detail("existing_transfer_id", manifest.transfer_id.clone()));
        }
        reused_manifest = Some((manifest, blobs));
    }

    // Snapshot authoritative rows while holding the lock only briefly.
    let snapshot = {
        let conn = state.db.lock();
        build_export_snapshot(
            &conn,
            state,
            &transfer_id,
            &asset_id,
            &target_library_id,
            &now_text,
        )?
    };
    let mut snapshot = snapshot;
    if let Some((existing_manifest, existing_blobs)) = &reused_manifest {
        let mut changes = manifest_source_changes(existing_manifest, &snapshot.manifest)?;
        if existing_blobs != &snapshot.blob_sizes {
            changes.push("blobs".to_string());
        }
        if !changes.is_empty() {
            return Err(conflict(
                "source_changed",
                "source asset changed after the existing package was written",
            )
            .with_detail("changes", json!(changes))
            .with_detail(
                "expected",
                json!({
                    "source_version_id": existing_manifest.source_version_id,
                    "metadata_revision": existing_manifest.metadata_revision,
                }),
            )
            .with_detail(
                "current",
                json!({
                    "source_version_id": snapshot.manifest.source_version_id,
                    "metadata_revision": snapshot.manifest.metadata_revision,
                }),
            ));
        }
        snapshot.manifest.package_digest = existing_manifest.package_digest.clone();
        snapshot.manifest.exported_at = existing_manifest.exported_at.clone();
    } else {
        // Verify source blobs and produce the package outside the lock.
        verify_source_blobs(state, &snapshot)?;
        let digest = manifest_digest(&snapshot.manifest, &snapshot.blob_sizes)?;
        snapshot.manifest.package_digest = digest;
        publish_package(
            state,
            &package_path,
            &snapshot.manifest,
            &snapshot.blob_sizes,
        )?;
        cleanup_guard = Some(PackageCleanupGuard::new(package_path.clone()));
    }

    let version_ids: Vec<String> = snapshot
        .manifest
        .versions
        .iter()
        .map(|version| version.version_id.clone())
        .collect();
    let file_count: u64 = snapshot
        .manifest
        .versions
        .iter()
        .map(|version| version.file_refs.len() as u64)
        .sum();
    let total_size_bytes: u64 = snapshot.blob_sizes.values().copied().sum();
    let result = TransferExportResult {
        transfer_id: transfer_id.clone(),
        asset_id: asset_id.clone(),
        source_library_id: source_library_id.clone(),
        target_library_id: target_library_id.clone(),
        package_dir: package_dir_text.clone(),
        package_digest: snapshot.manifest.package_digest.clone(),
        source_version_id: snapshot.manifest.source_version_id.clone(),
        metadata_revision: snapshot.manifest.metadata_revision,
        version_ids: version_ids.clone(),
        file_count,
        total_size_bytes,
        state: "exported".to_string(),
        already_exported: reused_manifest.is_some(),
    };
    let detail = json!({
        "package_dir": package_dir_text,
        "exported_at": snapshot.manifest.exported_at,
        "version_ids": version_ids,
        "file_count": file_count,
        "total_size_bytes": total_size_bytes,
    });

    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        drop(conn);
        // This call created the package but an idempotency replay owns the
        // result; drop our unreferenced package copy.
        drop(cleanup_guard.take());
        return Ok(replayed);
    }
    if let Some(existing) = load_receipt(&tx, &transfer_id, "export")? {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        drop(conn);
        // Another caller won the race with its own receipt/package dir; clean
        // up only the package directory this call published.
        drop(cleanup_guard.take());
        return replay_export_value(
            state,
            &existing,
            &transfer_id,
            &asset_id,
            &target_library_id,
            &package_path,
            &package_dir_text,
        );
    }
    let current = assets::load_asset(&tx, &asset_id)?
        .ok_or_else(|| not_found("asset_not_found", "resource not found"))?;
    if current.lifecycle != LifecycleState::Active
        || current.current_version_id.as_deref()
            != Some(snapshot.manifest.source_version_id.as_str())
        || current.metadata_revision != snapshot.manifest.metadata_revision
    {
        return Err(
            conflict("source_changed", "source asset changed while exporting")
                .with_detail(
                    "expected",
                    json!({
                        "source_version_id": snapshot.manifest.source_version_id,
                        "metadata_revision": snapshot.manifest.metadata_revision,
                    }),
                )
                .with_detail(
                    "current",
                    json!({
                        "current_version_id": current.current_version_id,
                        "metadata_revision": current.metadata_revision,
                        "lifecycle": current.lifecycle,
                    }),
                ),
        );
    }
    insert_receipt(
        &tx,
        &transfer_id,
        "export",
        &target_library_id,
        &asset_id,
        Some(&snapshot.manifest.source_version_id),
        Some(snapshot.manifest.metadata_revision),
        Some(&snapshot.manifest.package_digest),
        "exported",
        &detail,
        &now_text,
    )?;
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
    let resource = format!("asset:{asset_id}");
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
                "transfer_id": transfer_id,
                "asset_id": asset_id,
                "source_library_id": source_library_id,
                "target_library_id": target_library_id,
                "package_dir": package_dir_text,
                "package_digest": snapshot.manifest.package_digest,
                "source_version_id": snapshot.manifest.source_version_id,
                "metadata_revision": snapshot.manifest.metadata_revision,
                "version_ids": version_ids,
                "file_count": file_count,
                "total_size_bytes": total_size_bytes,
                "already_exported": false,
            }),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    crate::storage::store::insert_event(
        &tx,
        "transfer.exported",
        &now_text,
        &json!({
            "transfer_id": transfer_id,
            "asset_id": asset_id,
            "source_library_id": source_library_id,
            "target_library_id": target_library_id,
            "package_digest": snapshot.manifest.package_digest,
            "source_version_id": snapshot.manifest.source_version_id,
            "metadata_revision": snapshot.manifest.metadata_revision,
            "actor": auth.event_actor(),
        }),
    )
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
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
    if let Some(mut guard) = cleanup_guard.take() {
        guard.disarm();
    }
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok(value)
}

fn replay_export(
    state: &CoreState,
    receipt: &ReceiptRow,
    transfer_id: &str,
    asset_id: &str,
    target_library_id: &str,
    package_path: &Path,
    package_dir_text: &str,
) -> Result<Value, ApiError> {
    let value = replay_export_value(
        state,
        receipt,
        transfer_id,
        asset_id,
        target_library_id,
        package_path,
        package_dir_text,
    )?;
    Ok(value)
}

fn replay_export_value(
    state: &CoreState,
    receipt: &ReceiptRow,
    transfer_id: &str,
    asset_id: &str,
    target_library_id: &str,
    package_path: &Path,
    package_dir_text: &str,
) -> Result<Value, ApiError> {
    if receipt.peer_library_id != target_library_id || receipt.asset_id != asset_id {
        return Err(conflict(
            "transfer_id_conflict",
            "transfer_id was already used for a different export",
        ));
    }
    let detail = receipt.detail_value();
    let stored_dir = detail
        .get("package_dir")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !stored_dir.is_empty() && stored_dir != package_dir_text {
        return Err(conflict(
            "transfer_params_conflict",
            "transfer_id was already exported to a different package_dir",
        )
        .with_detail("expected_package_dir", stored_dir.to_string())
        .with_detail("package_dir", package_dir_text.to_string()));
    }
    if receipt.state == "exported" {
        // Verify the package is still intact; a missing package (crash before
        // receipt commit is handled elsewhere) can be regenerated from the
        // unchanged source.
        match read_verified_package(package_path) {
            Ok((manifest, _))
                if manifest.package_digest
                    == receipt.package_digest.clone().unwrap_or_default() => {}
            Ok(_) => {
                return Err(conflict(
                    "package_corrupt",
                    "existing package does not match the export receipt",
                ));
            }
            Err(error) => {
                let missing = error.details.get("reason").and_then(Value::as_str)
                    == Some("package_not_found");
                if !missing {
                    return Err(conflict(
                        "package_corrupt",
                        "existing package failed verification",
                    )
                    .with_detail("package_error", error.to_string()));
                }
                // Regenerate the package from the unchanged source.
                let exported_at = detail
                    .get("exported_at")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| receipt.created_at.clone());
                let snapshot = {
                    let conn = state.db.lock();
                    build_export_snapshot(
                        &conn,
                        state,
                        transfer_id,
                        asset_id,
                        target_library_id,
                        &exported_at,
                    )?
                };
                if snapshot.manifest.source_version_id
                    != receipt.source_version_id.clone().unwrap_or_default()
                    || snapshot.manifest.metadata_revision
                        != receipt.metadata_revision.unwrap_or_default()
                {
                    return Err(
                        conflict("source_changed", "source asset changed after export")
                            .with_detail(
                                "expected",
                                json!({
                                    "source_version_id": receipt.source_version_id,
                                    "metadata_revision": receipt.metadata_revision,
                                }),
                            )
                            .with_detail(
                                "current",
                                json!({
                                    "source_version_id": snapshot.manifest.source_version_id,
                                    "metadata_revision": snapshot.manifest.metadata_revision,
                                }),
                            ),
                    );
                }
                let mut snapshot = snapshot;
                snapshot.manifest.package_digest =
                    receipt.package_digest.clone().unwrap_or_default();
                if manifest_digest(&snapshot.manifest, &snapshot.blob_sizes)?
                    != snapshot.manifest.package_digest
                {
                    return Err(conflict(
                        "source_changed",
                        "source asset no longer matches the exported package digest",
                    ));
                }
                verify_source_blobs(state, &snapshot)?;
                publish_package(
                    state,
                    package_path,
                    &snapshot.manifest,
                    &snapshot.blob_sizes,
                )?;
                // Receipt already exists; no state change required.
            }
        }
    }
    let version_ids: Vec<String> = detail
        .get("version_ids")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let result = TransferExportResult {
        transfer_id: receipt.transfer_id.clone(),
        asset_id: receipt.asset_id.clone(),
        source_library_id: state.library_id().to_string(),
        target_library_id: receipt.peer_library_id.clone(),
        package_dir: if stored_dir.is_empty() {
            package_dir_text.to_string()
        } else {
            stored_dir.to_string()
        },
        package_digest: receipt.package_digest.clone().unwrap_or_default(),
        source_version_id: receipt.source_version_id.clone().unwrap_or_default(),
        metadata_revision: receipt.metadata_revision.unwrap_or_default(),
        version_ids,
        file_count: detail
            .get("file_count")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        total_size_bytes: detail
            .get("total_size_bytes")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        state: receipt.state.clone(),
        already_exported: true,
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

pub(super) fn check_import_version_id_conflicts(
    conn: &Connection,
    manifest: &TransferManifest,
) -> Result<(), ApiError> {
    if assets::load_asset(conn, &manifest.asset_id)?.is_some() {
        return Err(conflict(
            "asset_id_exists",
            "an asset with this asset_id already exists in the target library",
        )
        .with_detail("asset_id", manifest.asset_id.clone()));
    }
    for version in &manifest.versions {
        let existing: Option<String> = crate::storage::db::map_db(
            "transfer version_id conflict lookup",
            conn.query_row(
                "SELECT asset_id FROM asset_versions WHERE version_id = ?1",
                params![version.version_id],
                |row| row.get::<_, String>(0),
            )
            .optional(),
        )?;
        if let Some(existing_asset_id) = existing {
            return Err(conflict(
                "version_id_conflict",
                "a version with this version_id already exists in the target library",
            )
            .with_detail("version_id", version.version_id.clone())
            .with_detail("existing_asset_id", existing_asset_id)
            .with_detail("asset_id", manifest.asset_id.clone()));
        }
    }
    Ok(())
}
