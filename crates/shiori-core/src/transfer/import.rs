//! `admin.transfer.import`: validated receipt and asset insertion.

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, ErrorCode, IDEMPOTENCY_RETENTION_SECONDS, Placement, RightsField,
    TransferImportParams, TransferImportResult,
};

use super::export::check_import_version_id_conflicts;
use super::manifest::{PackageFileRef, PackageRights, PackageVersion, TransferManifest};
use super::package_verify::read_verified_package;
use super::paths::validate_package_dir_path;
use super::receipts::{ReceiptRow, insert_receipt, load_receipt};
use super::{conflict, invalid, validate_id, validate_transfer_id};
use crate::assets::{self};
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

// ---------------------------------------------------------------------------
// admin.transfer.import
// ---------------------------------------------------------------------------
pub(crate) fn import(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match import_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn import_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.transfer.import";
    crate::process::params::check_known_keys(
        values,
        &[
            "transfer_id",
            "source_library_id",
            "package_dir",
            "placement_override",
        ],
        "transfer import params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let placement_override = match object.get("placement_override") {
        None => None,
        Some(raw) => Some(crate::assets::placement::parse_placement_value(raw)?),
    };
    let parsed: TransferImportParams = crate::process::params::deserialize(values)?;
    let transfer_id = validate_transfer_id(&parsed.transfer_id, "transfer_id")?;
    let source_library_id = validate_id(&parsed.source_library_id, "source_library_id")?;
    if source_library_id == state.library_id() {
        return Err(conflict(
            "same_library",
            "source and target library must be different",
        ));
    }
    let (package_path, existed) = validate_package_dir_path(state, &parsed.package_dir, true)?;
    if !existed {
        return Err(invalid(
            "package_dir",
            "package_not_found",
            "package_dir does not exist",
        ));
    }
    let package_dir_text = package_path.to_string_lossy().into_owned();

    // Verify the package completely outside any database lock.
    let (manifest, blob_sizes) = read_verified_package(&package_path)?;
    if manifest.transfer_id != transfer_id {
        return Err(conflict(
            "package_mismatch",
            "package transfer_id does not match the request",
        ));
    }
    if manifest.source_library_id != source_library_id {
        return Err(conflict(
            "package_mismatch",
            "package source_library_id does not match the request",
        ));
    }
    if manifest.target_library_id != state.library_id() {
        return Err(ApiError::new(
            ErrorCode::OutOfScope,
            "package is addressed to a different target library",
        )
        .with_detail("reason", "target_library_mismatch")
        .with_detail("expected_target_library_id", state.library_id())
        .with_detail("package_target_library_id", manifest.target_library_id));
    }
    let package_digest = manifest.package_digest.clone();
    let asset_id = manifest.asset_id.clone();
    let target_placement = placement_override
        .clone()
        .unwrap_or_else(|| manifest.asset.placement.clone());
    crate::assets::placement::validate_placement(&target_placement, "placement_override.path")?;

    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);

    // Check an existing import receipt before doing any blob work.
    {
        let conn = state.db.lock();
        if let Some(receipt) = load_receipt(&conn, &transfer_id, "import")? {
            return replay_import_value(
                state,
                &receipt,
                &transfer_id,
                &source_library_id,
                &asset_id,
                &package_digest,
                Some(&target_placement),
            );
        }
        if let Some(key) = idempotency_key
            && let Some(replayed) = crate::storage::store::check_idempotency(
                &conn, &principal, METHOD, key, &hash, now,
            )?
        {
            return Ok(replayed);
        }
        check_import_version_id_conflicts(&conn, &manifest)?;
    }

    // Stage all blobs into the target content-addressed store outside locks.
    let mut placed: Vec<crate::storage::blob::PlacedBlob> = Vec::with_capacity(blob_sizes.len());
    for (sha, size) in &blob_sizes {
        let source = package_path.join("blobs").join(sha);
        let staged = crate::storage::blob::stage_raw_source_file(
            state.library.root(),
            &source,
            sha.clone(),
            "application/octet-stream".to_string(),
        )?;
        if staged.sha256 != *sha || staged.size_bytes != *size {
            return Err(invalid(
                "package_dir",
                "blob_digest_mismatch",
                "package blob changed during staging",
            ));
        }
        let placed_blob = staged.finalize()?;
        if placed_blob.sha256 != *sha || placed_blob.size_bytes != *size {
            return Err(invalid(
                "package_dir",
                "blob_digest_mismatch",
                "placed blob does not match the package",
            ));
        }
        placed.push(placed_blob);
    }

    let version_ids: Vec<String> = manifest
        .versions
        .iter()
        .map(|version| version.version_id.clone())
        .collect();
    let result = TransferImportResult {
        transfer_id: transfer_id.clone(),
        asset_id: asset_id.clone(),
        source_library_id: source_library_id.clone(),
        target_library_id: state.library_id().to_string(),
        version_ids: version_ids.clone(),
        current_version_id: manifest.source_version_id.clone(),
        placement: target_placement.clone(),
        imported: true,
        already_imported: false,
        package_digest: package_digest.clone(),
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;

    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        drop(conn);
        drop(placed);
        return Ok(replayed);
    }
    // Another import may have won a race while we staged blobs.
    if let Some(receipt) = load_receipt(&tx, &transfer_id, "import")? {
        let value = replay_import_value(
            state,
            &receipt,
            &transfer_id,
            &source_library_id,
            &asset_id,
            &package_digest,
            Some(&target_placement),
        )?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        drop(conn);
        drop(placed);
        return Ok(value);
    }
    if assets::load_asset(&tx, &asset_id)?.is_some() {
        return Err(conflict(
            "asset_id_exists",
            "an asset with this asset_id already exists in the target library",
        )
        .with_detail("asset_id", asset_id));
    }
    check_import_version_id_conflicts(&tx, &manifest)?;
    if let Some(owner) =
        crate::assets::placement::find_active_placement_owner(&tx, &target_placement.path, None)?
    {
        return Err(crate::assets::placement::placement_conflict_error(
            &owner,
            &target_placement.path,
        ));
    }

    let import_actor = auth.event_actor();
    insert_imported_asset(&tx, &manifest, &target_placement, &now_text, &import_actor)?;
    let collections = apply_import_collections(&tx, auth, &manifest, request_id, &now_text)?;
    let import_detail = json!({
        "package_dir": package_dir_text,
        "version_ids": version_ids,
        "current_version_id": manifest.source_version_id,
        "placement": { "path": target_placement.path },
        "placement_overridden": placement_override.is_some(),
        "collections": collections,
        "imported_at": now_text,
    });
    insert_receipt(
        &tx,
        &transfer_id,
        "import",
        &source_library_id,
        &asset_id,
        Some(&manifest.source_version_id),
        Some(manifest.metadata_revision),
        Some(&package_digest),
        "imported",
        &import_detail,
        &now_text,
    )?;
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
                "target_library_id": state.library_id(),
                "package_dir": package_dir_text,
                "package_digest": package_digest,
                "source_version_id": manifest.source_version_id,
                "metadata_revision": manifest.metadata_revision,
                "version_ids": version_ids,
                "placement": { "path": target_placement.path },
                "collections": collections,
            }),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    crate::storage::store::insert_event(
        &tx,
        "transfer.imported",
        &now_text,
        &json!({
            "transfer_id": transfer_id,
            "asset_id": asset_id,
            "source_library_id": source_library_id,
            "target_library_id": state.library_id(),
            "package_digest": package_digest,
            "source_version_id": manifest.source_version_id,
            "metadata_revision": manifest.metadata_revision,
            "version_ids": version_ids,
            "placement": { "path": target_placement.path },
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
    drop(placed);
    crate::process::fault::trigger("response.after_commit_before_send");

    // Best-effort derived rebuild outside the transaction; imported authority
    // rows stay committed even if a derivation pass fails.
    if let Err(error) = crate::search::reconcile_search_index(state) {
        crate::process::log::warn(
            "transfer_search_reconcile_failed",
            &[
                ("error_code", Value::String(error.code.as_str().to_string())),
                ("message", Value::String(error.message.clone())),
            ],
        );
    }
    Ok(value)
}

fn replay_import_value(
    state: &CoreState,
    receipt: &ReceiptRow,
    transfer_id: &str,
    source_library_id: &str,
    asset_id: &str,
    package_digest: &str,
    requested_placement: Option<&Placement>,
) -> Result<Value, ApiError> {
    if receipt.peer_library_id != source_library_id || receipt.asset_id != asset_id {
        return Err(conflict(
            "transfer_id_conflict",
            "transfer_id was already used for a different import",
        ));
    }
    if receipt.package_digest.as_deref() != Some(package_digest) {
        return Err(conflict(
            "package_digest_mismatch",
            "transfer_id was already imported with a different package",
        ));
    }
    let detail = receipt.detail_value();
    let placement_value = detail
        .get("placement")
        .cloned()
        .or_else(|| requested_placement.map(|placement| json!({ "path": placement.path })))
        .unwrap_or_else(|| json!({ "path": "/" }));
    let placement: Placement = serde_json::from_value(placement_value).map_err(|error| {
        crate::storage::db::internal_error("transfer import placement decode", error)
    })?;
    if let Some(requested) = requested_placement
        && requested.path != placement.path
    {
        return Err(conflict(
            "transfer_params_conflict",
            "transfer_id was already imported with a different placement",
        )
        .with_detail("expected_placement", placement.path)
        .with_detail("placement_override", requested.path.clone()));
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
    let current_version_id = detail
        .get("current_version_id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| receipt.source_version_id.clone())
        .unwrap_or_default();
    let result = TransferImportResult {
        transfer_id: transfer_id.to_string(),
        asset_id: receipt.asset_id.clone(),
        source_library_id: receipt.peer_library_id.clone(),
        target_library_id: state.library_id().to_string(),
        version_ids,
        current_version_id,
        placement,
        imported: false,
        already_imported: true,
        package_digest: package_digest.to_string(),
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

fn insert_imported_asset(
    conn: &Connection,
    manifest: &TransferManifest,
    target_placement: &Placement,
    now_text: &str,
    actor: &Value,
) -> Result<(), ApiError> {
    let metadata_fields = &manifest.asset.metadata.fields;
    let scenes_a = serde_json::to_string(&metadata_fields.applicable_scenes)
        .map_err(|error| crate::storage::db::internal_error("scene encode", error))?;
    let scenes_b = serde_json::to_string(&metadata_fields.avoid_scenes)
        .map_err(|error| crate::storage::db::internal_error("scene encode", error))?;
    let tags_json = serde_json::to_string(&metadata_fields.tags)
        .map_err(|error| crate::storage::db::internal_error("tags encode", error))?;
    let created_by_json = serde_json::to_string(&manifest.asset.created_by)
        .map_err(|error| crate::storage::db::internal_error("created_by encode", error))?;
    crate::storage::db::map_db(
        "transfer asset insert",
        conn.execute(
            "INSERT INTO assets(
                asset_id, asset_class, lifecycle, placement_path, current_version_id,
                metadata_revision, title, summary, description, category, series,
                applicable_scenes_json, avoid_scenes_json, notes, tags_json,
                created_at, updated_at, trashed_at, purge_after, purge_after_epoch,
                created_by_json
             ) VALUES (?1, ?2, 'active', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                       ?15, ?16, NULL, NULL, NULL, ?17)",
            params![
                manifest.asset_id,
                assets::asset_class_as_str(manifest.asset_class),
                target_placement.path,
                manifest.source_version_id,
                manifest.metadata_revision as i64,
                metadata_fields.title,
                metadata_fields.summary,
                metadata_fields.description,
                metadata_fields.category,
                metadata_fields.series,
                scenes_a,
                scenes_b,
                metadata_fields.notes,
                tags_json,
                manifest.asset.created_at,
                manifest.asset.updated_at,
                created_by_json,
            ],
        ),
    )?;
    for version in &manifest.versions {
        insert_imported_version(conn, &manifest.asset_id, version)?;
    }
    for (field, source) in &manifest.asset.metadata.field_sources {
        let source_json = serde_json::to_string(source)
            .map_err(|error| crate::storage::db::internal_error("field source encode", error))?;
        crate::storage::db::map_db(
            "transfer field source insert",
            conn.execute(
                "INSERT INTO metadata_field_sources(asset_id, field, source_json)
                 VALUES (?1, ?2, ?3)",
                params![manifest.asset_id, field, source_json],
            ),
        )?;
    }
    for entry in &manifest.asset.metadata.history {
        let source_json = serde_json::to_string(&entry.source)
            .map_err(|error| crate::storage::db::internal_error("history source encode", error))?;
        let changes_json = serde_json::to_string(&entry.changes)
            .map_err(|error| crate::storage::db::internal_error("history changes encode", error))?;
        crate::storage::db::map_db(
            "transfer history insert",
            conn.execute(
                "INSERT INTO metadata_history(asset_id, revision, at, source_json, changes_json)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    manifest.asset_id,
                    entry.revision as i64,
                    entry.at,
                    source_json,
                    changes_json
                ],
            ),
        )?;
    }
    let relation_source = manifest
        .asset
        .metadata
        .field_sources
        .get("relations")
        .cloned()
        .unwrap_or_else(|| import_field_source(now_text));
    let relation_source_json = serde_json::to_string(&relation_source)
        .map_err(|error| crate::storage::db::internal_error("relation source encode", error))?;
    for relation in &manifest.asset.relations {
        crate::storage::db::map_db(
            "transfer relation insert",
            conn.execute(
                "INSERT INTO asset_relations(asset_id, kind, target_asset_id, source_json)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    manifest.asset_id,
                    relation.kind.as_str(),
                    relation.asset_id,
                    relation_source_json
                ],
            ),
        )?;
    }
    if let Some(derivation) = &manifest.asset.derivation {
        let selection_json = serde_json::to_string(&derivation.selection).map_err(|error| {
            crate::storage::db::internal_error("derivation selection encode", error)
        })?;
        let params_json = serde_json::to_string(&derivation.params).map_err(|error| {
            crate::storage::db::internal_error("derivation params encode", error)
        })?;
        let delivery_id = match &derivation.source_delivery_id {
            Some(delivery_id) => {
                let exists: bool = crate::storage::db::map_db(
                    "transfer derivation delivery lookup",
                    conn.query_row(
                        "SELECT COUNT(*) > 0 FROM export_deliveries WHERE delivery_id = ?1",
                        params![delivery_id],
                        |row| row.get::<_, i64>(0).map(|value| value > 0),
                    ),
                )?;
                exists.then_some(delivery_id.clone())
            }
            None => None,
        };
        let delivery_index = delivery_id
            .as_ref()
            .and(derivation.source_delivery_item_index);
        crate::storage::db::map_db(
            "transfer derivation insert",
            conn.execute(
                "INSERT INTO asset_derivations(
                    child_asset_id, source_asset_id, source_version_id, selection_json,
                    processor_id, processor_version, params_json, source_delivery_id,
                    source_delivery_item_index, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    manifest.asset_id,
                    derivation.source_asset_id,
                    derivation.source_version_id,
                    selection_json,
                    derivation.processor.id,
                    derivation.processor.version,
                    params_json,
                    delivery_id,
                    delivery_index.map(|value| value as i64),
                    derivation.created_at,
                ],
            ),
        )?;
    }
    insert_imported_rights(conn, &manifest.asset_id, &manifest.asset.rights)?;
    crate::storage::store::insert_event(
        conn,
        "asset.created",
        now_text,
        &json!({
            "asset_id": manifest.asset_id,
            "version_id": manifest.source_version_id,
            "origin": "transfer_import",
            "transfer_id": manifest.transfer_id,
            "actor": actor,
        }),
    )
    .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    for version in &manifest.versions {
        crate::storage::store::insert_outbox(
            conn,
            "derived.version_stats",
            &json!({ "asset_id": manifest.asset_id, "version_id": version.version_id }),
            now_text,
        )
        .map_err(|error| crate::storage::db::internal_error("outbox insert", error))?;
        crate::storage::store::insert_outbox(
            conn,
            "derived.preview",
            &json!({ "asset_id": manifest.asset_id, "version_id": version.version_id }),
            now_text,
        )
        .map_err(|error| crate::storage::db::internal_error("outbox insert", error))?;
    }
    crate::storage::store::set_setting(conn, "search_documents_reconcile", "true")?;
    crate::storage::store::bump_index_generation(conn)?;
    Ok(())
}

fn import_field_source(now_text: &str) -> shiori_api::FieldSource {
    shiori_api::FieldSource {
        kind: shiori_api::FieldSourceKind::Admin,
        principal_id: Some("transfer_import".to_string()),
        session_id: None,
        adapter: Some("shiori-hub".to_string()),
        written_at: now_text.to_string(),
        based_on_version_id: None,
        review_status: Some(shiori_api::ReviewStatus::Accepted),
        reviewed_at: None,
        reviewer_id: None,
        policy: Some("transfer_import".to_string()),
        promotion_batch: None,
    }
}

fn insert_imported_version(
    conn: &Connection,
    asset_id: &str,
    version: &PackageVersion,
) -> Result<(), ApiError> {
    let created_by_json = serde_json::to_string(&version.created_by)
        .map_err(|error| crate::storage::db::internal_error("created_by encode", error))?;
    let facts_json = serde_json::to_string(&version.technical_facts)
        .map_err(|error| crate::storage::db::internal_error("facts encode", error))?;
    let frame_map_json = serde_json::to_string(&version.frame_map)
        .map_err(|error| crate::storage::db::internal_error("frame map encode", error))?;
    let sequences_json = serde_json::to_string(&version.sequences)
        .map_err(|error| crate::storage::db::internal_error("sequences encode", error))?;
    let summary_json = serde_json::to_string(&version.summary)
        .map_err(|error| crate::storage::db::internal_error("summary encode", error))?;
    crate::storage::db::map_db(
        "transfer version insert",
        conn.execute(
            "INSERT INTO asset_versions(
                version_id, asset_id, version_number, origin, created_at, created_by_json,
                technical_facts_json, frame_map_json, sequences_json, default_sequence,
                frame_structure_summary_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                version.version_id,
                asset_id,
                version.version_number as i64,
                assets::origin_as_str(version.origin),
                version.created_at,
                created_by_json,
                facts_json,
                frame_map_json,
                sequences_json,
                version.default_sequence,
                summary_json,
            ],
        ),
    )?;
    let mut file_refs: Vec<&PackageFileRef> = version.file_refs.iter().collect();
    file_refs.sort_by_key(|file_ref| file_ref.position);
    for file_ref in file_refs {
        let facts_json =
            match &file_ref.technical_facts {
                Some(facts) => Some(serde_json::to_string(facts).map_err(|error| {
                    crate::storage::db::internal_error("file facts encode", error)
                })?),
                None => None,
            };
        crate::storage::db::map_db(
            "transfer file ref insert",
            conn.execute(
                "INSERT INTO version_file_refs(
                    version_id, role, ordinal, position, name, mime, blob_sha256, size_bytes,
                    technical_facts_json, relative_path
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    version.version_id,
                    assets::role_as_str(file_ref.role),
                    file_ref.ordinal as i64,
                    file_ref.position as i64,
                    file_ref.name,
                    file_ref.mime,
                    file_ref.blob_sha256,
                    file_ref.size_bytes as i64,
                    facts_json,
                    file_ref.relative_path,
                ],
            ),
        )?;
        assets::ensure_blob_row(
            conn,
            &file_ref.blob_sha256,
            file_ref.size_bytes,
            &version.created_at,
        )?;
    }
    Ok(())
}

fn insert_imported_rights(
    conn: &Connection,
    asset_id: &str,
    rights: &PackageRights,
) -> Result<(), ApiError> {
    let fetch = |field: RightsField| -> (i64, Option<String>) {
        let value = rights
            .fields
            .get(field.as_str())
            .cloned()
            .unwrap_or_default();
        (i64::from(value.known), value.value)
    };
    let (sc_k, sc_v) = fetch(RightsField::SourceCredential);
    let (ls_k, ls_v) = fetch(RightsField::LicenseScope);
    let (vf_k, vf_v) = fetch(RightsField::ValidFrom);
    let (vu_k, vu_v) = fetch(RightsField::ValidUntil);
    let (rp_k, rp_v) = fetch(RightsField::ResponsibleParty);
    let (rs_k, rs_v) = fetch(RightsField::ReviewStatus);
    let (note_k, note_v) = fetch(RightsField::Note);
    let review_text = rs_v.unwrap_or_else(|| "unknown".to_string());
    let updated_by_json = serde_json::to_string(&rights.updated_by)
        .map_err(|error| crate::storage::db::internal_error("rights updated_by encode", error))?;
    crate::storage::db::map_db(
        "transfer rights insert",
        conn.execute(
            "INSERT INTO asset_rights(
                asset_id, source_credential_known, source_credential,
                license_scope_known, license_scope,
                valid_from_known, valid_from, valid_from_epoch,
                valid_until_known, valid_until, valid_until_epoch,
                responsible_party_known, responsible_party,
                review_status_known, review_status,
                note_known, note, revision, updated_at, updated_by_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
            params![
                asset_id,
                sc_k,
                sc_v,
                ls_k,
                ls_v,
                vf_k,
                vf_v,
                rights.valid_from_epoch,
                vu_k,
                vu_v,
                rights.valid_until_epoch,
                rp_k,
                rp_v,
                rs_k,
                review_text,
                note_k,
                note_v,
                rights.revision as i64,
                rights.updated_at,
                updated_by_json,
            ],
        ),
    )?;
    for entry in &rights.history {
        let source_json = serde_json::to_string(&entry.source)
            .map_err(|error| crate::storage::db::internal_error("rights source encode", error))?;
        let changes_json = serde_json::to_string(&entry.changes)
            .map_err(|error| crate::storage::db::internal_error("rights changes encode", error))?;
        crate::storage::db::map_db(
            "transfer rights history insert",
            conn.execute(
                "INSERT INTO asset_rights_history(
                    asset_id, revision, at, source_json, changes_json, batch_id
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    asset_id,
                    entry.revision as i64,
                    entry.at,
                    source_json,
                    changes_json,
                    entry.batch_id,
                ],
            ),
        )?;
    }
    Ok(())
}

fn apply_import_collections(
    conn: &Connection,
    auth: &AuthContext,
    manifest: &TransferManifest,
    request_id: &str,
    now_text: &str,
) -> Result<Vec<Value>, ApiError> {
    let mut applied = Vec::new();
    let actor_json = serde_json::to_string(&auth.actor_ref())
        .map_err(|error| crate::storage::db::internal_error("actor encode", error))?;
    let source = import_field_source(now_text);
    let source_json = serde_json::to_string(&source)
        .map_err(|error| crate::storage::db::internal_error("field source encode", error))?;
    let mut has_membership = false;
    for collection in &manifest.asset.collections {
        let existing: Option<(String, String, i64)> = crate::storage::db::map_db(
            "transfer collection lookup",
            conn.query_row(
                "SELECT collection_id, name, revision FROM collections WHERE name = ?1",
                params![collection.name],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional(),
        )?;
        let (collection_id, target_revision, created) = match existing {
            Some((id, _, revision)) => (id, revision.max(0) as u64, false),
            None => {
                let id = uuid::Uuid::new_v4().to_string();
                crate::storage::db::map_db(
                    "transfer collection insert",
                    conn.execute(
                        "INSERT INTO collections(
                            collection_id, name, description, revision,
                            created_at, updated_at, created_by_json
                         ) VALUES (?1, ?2, ?3, 1, ?4, ?4, ?5)",
                        params![
                            id,
                            collection.name,
                            collection.description,
                            now_text,
                            actor_json
                        ],
                    ),
                )?;
                crate::storage::store::insert_event(
                    conn,
                    "collection.created",
                    now_text,
                    &json!({
                        "collection_id": id,
                        "name": collection.name,
                        "revision": 1,
                        "actor": auth.event_actor(),
                    }),
                )
                .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
                let resource = format!("collection:{id}");
                crate::storage::store::insert_audit(
                    conn,
                    &auth.audit_record(
                        now_text,
                        request_id,
                        "admin.transfer.import",
                        Some(&resource),
                        "ok",
                        None,
                        json!({
                            "op": "create",
                            "collection_id": id,
                            "name": collection.name,
                            "transfer_id": manifest.transfer_id,
                        }),
                    ),
                )
                .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
                (id, 1u64, true)
            }
        };
        let already_member: bool = crate::storage::db::map_db(
            "transfer collection member lookup",
            conn.query_row(
                "SELECT COUNT(*) > 0 FROM collection_members
                 WHERE collection_id = ?1 AND asset_id = ?2",
                params![collection_id, manifest.asset_id],
                |row| row.get::<_, i64>(0).map(|value| value > 0),
            ),
        )?;
        if !already_member {
            crate::storage::db::map_db(
                "transfer collection member insert",
                conn.execute(
                    "INSERT INTO collection_members(collection_id, asset_id, added_at, added_by_json)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![collection_id, manifest.asset_id, now_text, actor_json],
                ),
            )?;
            let next_revision = target_revision.saturating_add(1);
            crate::storage::db::map_db(
                "transfer collection revision bump",
                conn.execute(
                    "UPDATE collections SET revision = ?1, updated_at = ?2
                     WHERE collection_id = ?3",
                    params![next_revision as i64, now_text, collection_id],
                ),
            )?;
            crate::storage::store::insert_event(
                conn,
                "collection.updated",
                now_text,
                &json!({
                    "collection_id": collection_id,
                    "revision": next_revision,
                    "added": [manifest.asset_id],
                    "removed": [],
                    "actor": auth.event_actor(),
                }),
            )
            .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
            let resource = format!("collection:{collection_id}");
            crate::storage::store::insert_audit(
                conn,
                &auth.audit_record(
                    now_text,
                    request_id,
                    "admin.transfer.import",
                    Some(&resource),
                    "ok",
                    None,
                    json!({
                        "op": "add_members",
                        "collection_id": collection_id,
                        "added": [manifest.asset_id],
                        "removed": [],
                        "transfer_id": manifest.transfer_id,
                    }),
                ),
            )
            .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
            has_membership = true;
        }
        applied.push(json!({
            "source_collection_id": collection.collection_id,
            "target_collection_id": collection_id,
            "name": collection.name,
            "created": created,
            "added": !already_member,
        }));
    }
    let field_source_exists: bool = crate::storage::db::map_db(
        "transfer collections source lookup",
        conn.query_row(
            "SELECT COUNT(*) > 0 FROM metadata_field_sources
             WHERE asset_id = ?1 AND field = 'collections'",
            params![manifest.asset_id],
            |row| row.get::<_, i64>(0).map(|value| value > 0),
        ),
    )?;
    if has_membership && !field_source_exists {
        crate::storage::db::map_db(
            "transfer collections source insert",
            conn.execute(
                "INSERT INTO metadata_field_sources(asset_id, field, source_json)
                 VALUES (?1, 'collections', ?2)",
                params![manifest.asset_id, source_json],
            ),
        )?;
    }
    Ok(applied)
}
