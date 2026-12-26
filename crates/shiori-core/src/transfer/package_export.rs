//! Building an export snapshot and publishing a self-contained, digest-bound package.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::io::Write;
use std::path::{Path, PathBuf};

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use serde_json::json;
use shiori_api::{
    ActorRef, ApiError, ErrorCode, LifecycleState, MetadataView, Placement, RightsFieldChange,
    RightsFieldValue, RightsSource,
};

use super::manifest::{
    PackageAsset, PackageCollection, PackageFileRef, PackageRights, PackageRightsHistory,
    PackageVersion, TransferManifest,
};
use super::{TRANSFER_PACKAGE_SCHEMA_VERSION, conflict, invalid, log_io, not_found};
use crate::assets::{self, AssetRow};
use crate::process::auth::sha256_hex;
use crate::process::state::CoreState;
use crate::storage::canonical_json::canonical_json_bytes;

// ---------------------------------------------------------------------------
// Export snapshot and package publication
// ---------------------------------------------------------------------------
pub(super) struct ExportSnapshot {
    pub(super) manifest: TransferManifest,
    pub(super) blob_sizes: BTreeMap<String, u64>,
}

fn load_metadata_view_for_export(
    conn: &Connection,
    asset: &AssetRow,
) -> Result<MetadataView, ApiError> {
    let field_sources = crate::metadata::commands::load_field_sources(conn, &asset.asset_id)?;
    let history = assets::load_history(conn, &asset.asset_id)?;
    Ok(MetadataView {
        revision: asset.metadata_revision,
        fields: asset.metadata.clone(),
        field_sources,
        history,
    })
}

fn load_package_rights(conn: &Connection, asset_id: &str) -> Result<PackageRights, ApiError> {
    let row = crate::storage::db::map_db(
        "transfer rights lookup",
        conn.query_row(
            "SELECT source_credential_known, source_credential,
                    license_scope_known, license_scope,
                    valid_from_known, valid_from, valid_from_epoch,
                    valid_until_known, valid_until, valid_until_epoch,
                    responsible_party_known, responsible_party,
                    review_status_known, review_status,
                    note_known, note, revision, updated_at, updated_by_json
             FROM asset_rights WHERE asset_id = ?1",
            params![asset_id],
            |row| {
                let known = |index: usize| -> rusqlite::Result<bool> {
                    row.get::<_, i64>(index).map(|value| value != 0)
                };
                Ok((
                    known(0)?,
                    row.get::<_, Option<String>>(1)?,
                    known(2)?,
                    row.get::<_, Option<String>>(3)?,
                    known(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<i64>>(6)?,
                    known(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, Option<i64>>(9)?,
                    known(10)?,
                    row.get::<_, Option<String>>(11)?,
                    known(12)?,
                    row.get::<_, Option<String>>(13)?,
                    known(14)?,
                    row.get::<_, Option<String>>(15)?,
                    row.get::<_, i64>(16)?,
                    row.get::<_, String>(17)?,
                    row.get::<_, String>(18)?,
                ))
            },
        )
        .optional(),
    )?;
    let Some((
        sc_known,
        sc_value,
        ls_known,
        ls_value,
        vf_known,
        vf_value,
        vf_epoch,
        vu_known,
        vu_value,
        vu_epoch,
        rp_known,
        rp_value,
        rs_known,
        rs_value,
        note_known,
        note_value,
        revision,
        updated_at,
        updated_by_json,
    )) = row
    else {
        return Err(crate::storage::db::internal_error(
            "transfer rights lookup",
            "asset is missing rights row",
        ));
    };
    let mut fields = BTreeMap::new();
    fields.insert(
        "source_credential".to_string(),
        RightsFieldValue {
            known: sc_known,
            value: sc_value,
        },
    );
    fields.insert(
        "license_scope".to_string(),
        RightsFieldValue {
            known: ls_known,
            value: ls_value,
        },
    );
    fields.insert(
        "valid_from".to_string(),
        RightsFieldValue {
            known: vf_known,
            value: vf_value,
        },
    );
    fields.insert(
        "valid_until".to_string(),
        RightsFieldValue {
            known: vu_known,
            value: vu_value,
        },
    );
    fields.insert(
        "responsible_party".to_string(),
        RightsFieldValue {
            known: rp_known,
            value: rp_value,
        },
    );
    fields.insert(
        "review_status".to_string(),
        RightsFieldValue {
            known: rs_known,
            value: if rs_known {
                rs_value.or_else(|| Some("unknown".to_string()))
            } else {
                None
            },
        },
    );
    fields.insert(
        "note".to_string(),
        RightsFieldValue {
            known: note_known,
            value: note_value,
        },
    );
    let updated_by: ActorRef = serde_json::from_str(&updated_by_json).map_err(|error| {
        crate::storage::db::internal_error("transfer rights updated_by decode", error)
    })?;
    let history_rows: Vec<PackageRightsHistory> = {
        let mut statement = crate::storage::db::map_db(
            "transfer rights history prepare",
            conn.prepare(
                "SELECT revision, at, source_json, changes_json, batch_id
                 FROM asset_rights_history WHERE asset_id = ?1 ORDER BY revision ASC",
            ),
        )?;
        let rows = statement
            .query_map(params![asset_id], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        let mut out = Vec::new();
        for (revision, at, source_json, changes_json, batch_id) in
            crate::storage::db::map_db("transfer rights history query", rows)?
        {
            let source: RightsSource = serde_json::from_str(&source_json).map_err(|error| {
                crate::storage::db::internal_error("transfer rights source decode", error)
            })?;
            let changes: Vec<RightsFieldChange> =
                serde_json::from_str(&changes_json).map_err(|error| {
                    crate::storage::db::internal_error("transfer rights changes decode", error)
                })?;
            out.push(PackageRightsHistory {
                revision: revision.max(0) as u64,
                at,
                source,
                changes,
                batch_id,
            });
        }
        out
    };
    Ok(PackageRights {
        revision: revision.max(0) as u64,
        updated_at,
        updated_by,
        fields,
        valid_from_epoch: vf_epoch,
        valid_until_epoch: vu_epoch,
        history: history_rows,
    })
}

fn load_package_collections(
    conn: &Connection,
    asset_id: &str,
) -> Result<Vec<PackageCollection>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "transfer collections prepare",
        conn.prepare(
            "SELECT c.collection_id, c.name, c.description, c.revision,
                    c.created_at, c.updated_at, c.created_by_json,
                    m.added_at, m.added_by_json
             FROM collection_members m
             JOIN collections c ON c.collection_id = m.collection_id
             WHERE m.asset_id = ?1
             ORDER BY c.name ASC, c.collection_id ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![asset_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let mut out = Vec::new();
    for (
        collection_id,
        name,
        description,
        revision,
        created_at,
        updated_at,
        created_by_json,
        added_at,
        added_by_json,
    ) in crate::storage::db::map_db("transfer collections query", rows)?
    {
        let created_by: ActorRef = serde_json::from_str(&created_by_json).map_err(|error| {
            crate::storage::db::internal_error("transfer collection created_by decode", error)
        })?;
        let added_by: ActorRef = serde_json::from_str(&added_by_json).map_err(|error| {
            crate::storage::db::internal_error("transfer collection added_by decode", error)
        })?;
        out.push(PackageCollection {
            collection_id,
            name,
            description,
            revision: revision.max(1) as u64,
            created_at,
            updated_at,
            created_by,
            added_at,
            added_by,
        });
    }
    Ok(out)
}

fn load_package_versions(
    conn: &Connection,
    asset_id: &str,
) -> Result<Vec<PackageVersion>, ApiError> {
    let version_ids: Vec<String> = {
        let mut statement = crate::storage::db::map_db(
            "transfer versions prepare",
            conn.prepare(
                "SELECT version_id FROM asset_versions
                 WHERE asset_id = ?1 ORDER BY version_number ASC, version_id ASC",
            ),
        )?;
        let rows = statement
            .query_map(params![asset_id], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("transfer versions query", rows)?
    };
    let mut out = Vec::with_capacity(version_ids.len());
    for version_id in version_ids {
        let Some(version) = assets::load_version(conn, &version_id)? else {
            return Err(crate::storage::db::internal_error(
                "transfer version lookup",
                "version row disappeared",
            ));
        };
        let mut position_statement = crate::storage::db::map_db(
            "transfer version positions prepare",
            conn.prepare(
                "SELECT position FROM version_file_refs
                 WHERE version_id = ?1 ORDER BY position ASC",
            ),
        )?;
        let positions = position_statement
            .query_map(params![version_id], |row| row.get::<_, i64>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        let positions = crate::storage::db::map_db("transfer version positions query", positions)?;
        let file_refs = version
            .file_refs
            .iter()
            .enumerate()
            .map(|(index, file_ref)| PackageFileRef {
                role: file_ref.role,
                ordinal: file_ref.ordinal,
                // Preserve stored positions, including intentionally sparse
                // positions created by an earlier import, rather than
                // renumbering on every export.
                position: positions
                    .get(index)
                    .map(|value| (*value).max(0) as u32)
                    .unwrap_or(index as u32),
                name: file_ref.name.clone(),
                mime: file_ref.mime.clone(),
                blob_sha256: file_ref.blob_sha256.clone(),
                size_bytes: file_ref.size_bytes,
                technical_facts: file_ref.technical_facts.clone(),
                relative_path: file_ref.relative_path.clone(),
            })
            .collect();
        out.push(PackageVersion {
            version_id: version.version_id,
            version_number: version.version_number,
            origin: version.origin,
            created_at: version.created_at,
            created_by: version.created_by,
            technical_facts: version.technical_facts,
            frame_map: version.frame_map,
            sequences: version.sequences,
            default_sequence: version.default_sequence,
            summary: version.summary,
            file_refs,
        });
    }
    Ok(out)
}

pub(super) fn build_export_snapshot(
    conn: &Connection,
    state: &CoreState,
    transfer_id: &str,
    asset_id: &str,
    target_library_id: &str,
    exported_at: &str,
) -> Result<ExportSnapshot, ApiError> {
    let Some(asset) = assets::load_asset(conn, asset_id)? else {
        return Err(not_found("asset_not_found", "resource not found"));
    };
    if asset.lifecycle != LifecycleState::Active {
        return Err(
            conflict("asset_not_active", "only active assets can be exported")
                .with_detail("lifecycle", json!(asset.lifecycle)),
        );
    }
    let Some(current_version_id) = asset.current_version_id.clone() else {
        return Err(conflict(
            "asset_missing_current_version",
            "asset has no current version",
        ));
    };
    let versions = load_package_versions(conn, asset_id)?;
    if !versions
        .iter()
        .any(|version| version.version_id == current_version_id)
    {
        return Err(conflict(
            "asset_missing_current_version",
            "asset current version is missing",
        ));
    }
    let created_by_json: String = crate::storage::db::map_db(
        "transfer asset created_by",
        conn.query_row(
            "SELECT created_by_json FROM assets WHERE asset_id = ?1",
            params![asset_id],
            |row| row.get(0),
        ),
    )?;
    let created_by: ActorRef = serde_json::from_str(&created_by_json).map_err(|error| {
        crate::storage::db::internal_error("transfer asset created_by decode", error)
    })?;
    let metadata = load_metadata_view_for_export(conn, &asset)?;
    let derivation = assets::load_asset_derivation(conn, asset_id)?;
    let relations = assets::load_relations(conn, asset_id)?;
    let collections = load_package_collections(conn, asset_id)?;
    let rights = load_package_rights(conn, asset_id)?;

    let mut blob_sizes: BTreeMap<String, u64> = BTreeMap::new();
    for version in &versions {
        for file_ref in &version.file_refs {
            if let Some(existing) = blob_sizes.get(&file_ref.blob_sha256) {
                if *existing != file_ref.size_bytes {
                    return Err(crate::storage::db::internal_error(
                        "transfer blob size conflict",
                        "same blob referenced with different sizes",
                    ));
                }
            } else {
                blob_sizes.insert(file_ref.blob_sha256.clone(), file_ref.size_bytes);
            }
        }
    }

    let manifest = TransferManifest {
        schema_version: TRANSFER_PACKAGE_SCHEMA_VERSION,
        transfer_id: transfer_id.to_string(),
        source_library_id: state.library_id().to_string(),
        target_library_id: target_library_id.to_string(),
        asset_id: asset_id.to_string(),
        asset_class: asset.asset_class,
        exported_at: exported_at.to_string(),
        source_version_id: current_version_id,
        metadata_revision: asset.metadata_revision,
        package_digest: String::new(),
        asset: PackageAsset {
            placement: Placement {
                path: asset.placement_path.clone(),
            },
            lifecycle: asset.lifecycle,
            created_at: asset.created_at.clone(),
            updated_at: asset.updated_at.clone(),
            created_by,
            metadata,
            derivation,
            relations,
            collections,
            rights,
        },
        versions,
    };
    Ok(ExportSnapshot {
        manifest,
        blob_sizes,
    })
}

pub(super) fn manifest_digest(
    manifest: &TransferManifest,
    blob_sizes: &BTreeMap<String, u64>,
) -> Result<String, ApiError> {
    let mut value = serde_json::to_value(manifest)
        .map_err(|error| crate::storage::db::internal_error("transfer manifest encode", error))?;
    if let Some(object) = value.as_object_mut() {
        object.remove("package_digest");
    }
    let mut material = canonical_json_bytes(&value)?;
    material.extend_from_slice(b"\nblobs\n");
    for (sha, size) in blob_sizes {
        material.extend_from_slice(format!("{sha}:{size}\n").as_bytes());
    }
    Ok(sha256_hex(material))
}

pub(super) fn verify_blob_file(
    path: &Path,
    expected_sha: &str,
    expected_size: u64,
) -> Result<(), ApiError> {
    let meta = fs::symlink_metadata(path).map_err(|_| {
        invalid(
            "blobs",
            "blob_missing",
            format!("package blob {expected_sha} is missing"),
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(invalid(
            "blobs",
            "blob_not_regular_file",
            format!("package blob {expected_sha} is not a regular file"),
        ));
    }
    if meta.len() != expected_size {
        return Err(invalid(
            "blobs",
            "blob_size_mismatch",
            format!("package blob {expected_sha} size does not match manifest"),
        ));
    }
    let mut file = File::open(path).map_err(|error| {
        log_io("open source blob", &error);
        ApiError::new(ErrorCode::Internal, "failed to read blob")
    })?;
    let (sha, size) = hash_reader(&mut file)?;
    if sha != expected_sha || size != expected_size {
        return Err(invalid(
            "blobs",
            "blob_digest_mismatch",
            format!("package blob {expected_sha} does not match its content hash"),
        ));
    }
    Ok(())
}

fn hash_reader(reader: &mut impl Read) -> Result<(String, u64), ApiError> {
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    let mut size = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|error| crate::storage::db::internal_error("hash reader", error))?;
        if read == 0 {
            break;
        }
        size += read as u64;
        hasher.update(&buffer[..read]);
    }
    Ok((hex::encode(hasher.finalize()), size))
}

pub(super) fn verify_source_blobs(
    state: &CoreState,
    snapshot: &ExportSnapshot,
) -> Result<(), ApiError> {
    for (sha, size) in &snapshot.blob_sizes {
        let path = crate::storage::blob::blob_path(state.library.root(), sha);
        let meta = fs::symlink_metadata(&path).map_err(|_| {
            ApiError::new(ErrorCode::Internal, "source blob is missing")
                .with_detail("reason", "source_blob_missing")
                .with_detail("blob_sha256", sha.as_str())
        })?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(
                ApiError::new(ErrorCode::Internal, "source blob is not a regular file")
                    .with_detail("reason", "source_blob_invalid")
                    .with_detail("blob_sha256", sha.as_str()),
            );
        }
        let mut file = File::open(&path).map_err(|error| {
            log_io("open source blob", &error);
            ApiError::new(ErrorCode::Internal, "failed to read source blob")
        })?;
        let (actual_sha, actual_size) = hash_reader(&mut file)?;
        if actual_sha != *sha || actual_size != *size {
            return Err(
                ApiError::new(ErrorCode::Internal, "source blob failed verification")
                    .with_detail("reason", "source_blob_corrupt")
                    .with_detail("blob_sha256", sha.as_str()),
            );
        }
    }
    Ok(())
}

pub(super) struct TempDirGuard {
    pub(super) path: PathBuf,
    pub(super) armed: bool,
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

/// Removes a package directory published by the current export call unless
/// the call commits its receipt successfully. Reused pre-existing packages
/// never create this guard.
pub(super) struct PackageCleanupGuard {
    path: PathBuf,
    armed: bool,
}

impl PackageCleanupGuard {
    pub(super) fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    pub(super) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PackageCleanupGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

pub(super) fn write_synced(path: &Path, bytes: &[u8]) -> Result<(), ApiError> {
    let mut file = File::create(path).map_err(|error| {
        log_io("create transfer package file", &error);
        ApiError::new(ErrorCode::Internal, "failed to write transfer package")
    })?;
    file.write_all(bytes).map_err(|error| {
        log_io("write transfer package file", &error);
        ApiError::new(ErrorCode::Internal, "failed to write transfer package")
    })?;
    file.sync_all().map_err(|error| {
        log_io("sync transfer package file", &error);
        ApiError::new(ErrorCode::Internal, "failed to write transfer package")
    })?;
    Ok(())
}

pub(super) fn copy_file_verified(
    source: &Path,
    dest: &Path,
    expected_sha: &str,
    expected_size: u64,
) -> Result<(), ApiError> {
    use sha2::Digest;
    let mut reader = File::open(source).map_err(|error| {
        log_io("open source blob for copy", &error);
        ApiError::new(ErrorCode::Internal, "failed to read source blob")
    })?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut writer = options.open(dest).map_err(|error| {
        log_io("create package blob", &error);
        ApiError::new(ErrorCode::Internal, "failed to write transfer package")
    })?;
    let mut hasher = sha2::Sha256::new();
    let mut size = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|error| crate::storage::db::internal_error("read source blob", error))?;
        if read == 0 {
            break;
        }
        size += read as u64;
        hasher.update(&buffer[..read]);
        writer
            .write_all(&buffer[..read])
            .map_err(|error| crate::storage::db::internal_error("write package blob", error))?;
    }
    writer
        .sync_all()
        .map_err(|error| crate::storage::db::internal_error("sync package blob", error))?;
    let sha = hex::encode(hasher.finalize());
    if sha != expected_sha || size != expected_size {
        return Err(
            ApiError::new(ErrorCode::Internal, "source blob failed verification")
                .with_detail("reason", "source_blob_corrupt")
                .with_detail("blob_sha256", expected_sha),
        );
    }
    Ok(())
}
