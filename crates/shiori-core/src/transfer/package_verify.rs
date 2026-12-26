//! Reading, verifying and validating an incoming package against its manifest.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self};
use std::path::Path;

use serde_json::Value;
use shiori_api::{ApiError, ErrorCode, LifecycleState, RelationKind, RightsField};

use super::manifest::{PackageRights, PackageVersion, TransferManifest};
use super::package_export::{
    TempDirGuard, copy_file_verified, manifest_digest, verify_blob_file, write_synced,
};
use super::paths::validate_package_relative_path;
use super::{
    MAX_MANIFEST_BYTES, TRANSFER_PACKAGE_SCHEMA_VERSION, conflict, invalid, is_digest, log_io,
    validate_id, validate_transfer_id,
};
use crate::assets::{self};
use crate::process::state::CoreState;

pub(super) fn publish_package(
    state: &CoreState,
    target: &Path,
    manifest: &TransferManifest,
    blob_sizes: &BTreeMap<String, u64>,
) -> Result<(), ApiError> {
    let parent = target.parent().ok_or_else(|| {
        invalid(
            "package_dir",
            "invalid_package_dir",
            "package_dir has no parent directory",
        )
    })?;
    let temp_name = format!(".shiori-transfer-{}.tmp", uuid::Uuid::new_v4());
    let temp_path = parent.join(temp_name);
    fs::create_dir(&temp_path).map_err(|error| {
        log_io("create transfer staging dir", &error);
        ApiError::new(ErrorCode::Internal, "failed to stage transfer package")
    })?;
    let mut guard = TempDirGuard {
        path: temp_path.clone(),
        armed: true,
    };
    let blobs_dir = temp_path.join("blobs");
    fs::create_dir(&blobs_dir).map_err(|error| {
        log_io("create transfer blobs dir", &error);
        ApiError::new(ErrorCode::Internal, "failed to stage transfer package")
    })?;
    for (sha, size) in blob_sizes {
        let source = crate::storage::blob::blob_path(state.library.root(), sha);
        let dest = blobs_dir.join(sha);
        copy_file_verified(&source, &dest, sha, *size)?;
    }
    let manifest_json = serde_json::to_vec_pretty(manifest)
        .map_err(|error| crate::storage::db::internal_error("transfer manifest encode", error))?;
    write_synced(&temp_path.join("transfer.json"), &manifest_json)?;
    match fs::symlink_metadata(target) {
        Ok(_) => {
            return Err(conflict("package_dir_exists", "package_dir already exists"));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            log_io("inspect package target", &error);
            return Err(ApiError::new(
                ErrorCode::Internal,
                "failed to inspect package_dir",
            ));
        }
    }
    fs::rename(&temp_path, target).map_err(|error| {
        log_io("publish transfer package", &error);
        ApiError::new(ErrorCode::Internal, "failed to publish transfer package")
    })?;
    guard.armed = false;
    #[cfg(unix)]
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Reads and fully verifies an existing package directory. Returns the
/// manifest and blob map when valid; path/symlink/digest problems are
/// reported as `invalid_request` with stable reasons.
pub(super) fn read_verified_package(
    package_dir: &Path,
) -> Result<(TransferManifest, BTreeMap<String, u64>), ApiError> {
    let root_meta = fs::symlink_metadata(package_dir).map_err(|_| {
        invalid(
            "package_dir",
            "package_not_found",
            "package_dir does not exist",
        )
    })?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(invalid(
            "package_dir",
            "not_directory",
            "package_dir must be a real directory",
        ));
    }
    let manifest_path = package_dir.join("transfer.json");
    let manifest_meta = fs::symlink_metadata(&manifest_path).map_err(|_| {
        invalid(
            "package_dir",
            "manifest_missing",
            "package transfer.json is missing",
        )
    })?;
    if manifest_meta.file_type().is_symlink() || !manifest_meta.is_file() {
        return Err(invalid(
            "package_dir",
            "manifest_invalid",
            "package transfer.json must be a regular file",
        ));
    }
    if manifest_meta.len() > MAX_MANIFEST_BYTES {
        return Err(invalid(
            "package_dir",
            "manifest_too_large",
            "package transfer.json exceeds the size limit",
        ));
    }
    let bytes = fs::read(&manifest_path).map_err(|error| {
        log_io("read transfer manifest", &error);
        invalid(
            "package_dir",
            "manifest_unreadable",
            "package transfer.json is not readable",
        )
    })?;
    let manifest: TransferManifest = serde_json::from_slice(&bytes).map_err(|error| {
        invalid(
            "package_dir",
            "manifest_invalid",
            format!("package transfer.json is invalid: {error}"),
        )
    })?;
    if manifest.schema_version != TRANSFER_PACKAGE_SCHEMA_VERSION {
        return Err(invalid(
            "package_dir",
            "unsupported_package_schema",
            format!(
                "unsupported transfer package schema version {}",
                manifest.schema_version
            ),
        ));
    }
    validate_manifest(&manifest)?;

    let mut blob_sizes: BTreeMap<String, u64> = BTreeMap::new();
    for version in &manifest.versions {
        for file_ref in &version.file_refs {
            if let Some(existing) = blob_sizes.get(&file_ref.blob_sha256) {
                if *existing != file_ref.size_bytes {
                    return Err(invalid(
                        "package_dir",
                        "manifest_invalid",
                        "same blob is referenced with different sizes",
                    ));
                }
            } else {
                blob_sizes.insert(file_ref.blob_sha256.clone(), file_ref.size_bytes);
            }
        }
    }
    let expected_digest = manifest_digest(&manifest, &blob_sizes)?;
    if !is_digest(&manifest.package_digest) || expected_digest != manifest.package_digest {
        return Err(invalid(
            "package_dir",
            "package_digest_mismatch",
            "package_digest does not match the package contents",
        ));
    }
    let blobs_dir = package_dir.join("blobs");
    let blobs_meta = fs::symlink_metadata(&blobs_dir).map_err(|_| {
        invalid(
            "package_dir",
            "blobs_missing",
            "package blobs directory is missing",
        )
    })?;
    if blobs_meta.file_type().is_symlink() || !blobs_meta.is_dir() {
        return Err(invalid(
            "package_dir",
            "blobs_invalid",
            "package blobs must be a real directory",
        ));
    }
    let mut found: BTreeSet<String> = BTreeSet::new();
    let entries = fs::read_dir(&blobs_dir).map_err(|error| {
        log_io("read package blobs dir", &error);
        invalid(
            "package_dir",
            "blobs_unreadable",
            "package blobs directory is not readable",
        )
    })?;
    for entry in entries {
        let entry = entry.map_err(|error| {
            log_io("read package blob entry", &error);
            invalid(
                "package_dir",
                "blobs_unreadable",
                "package blobs directory is not readable",
            )
        })?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let meta = entry.metadata().map_err(|error| {
            log_io("inspect package blob", &error);
            invalid(
                "package_dir",
                "blobs_invalid",
                "package blob could not be inspected",
            )
        })?;
        if meta.file_type().is_symlink() || !meta.is_file() || !is_digest(&name) {
            return Err(invalid(
                "package_dir",
                "blobs_invalid",
                "package blobs directory contains an unexpected entry",
            ));
        }
        if !found.insert(name) {
            return Err(invalid(
                "package_dir",
                "blobs_invalid",
                "duplicate package blob entry",
            ));
        }
    }
    if found != blob_sizes.keys().cloned().collect::<BTreeSet<_>>() {
        return Err(invalid(
            "package_dir",
            "blobs_mismatch",
            "package blobs do not match referenced blobs",
        ));
    }
    for (sha, size) in &blob_sizes {
        verify_blob_file(&blobs_dir.join(sha), sha, *size)?;
    }
    Ok((manifest, blob_sizes))
}

fn validate_manifest(manifest: &TransferManifest) -> Result<(), ApiError> {
    let bad = |message: &str| invalid("package_dir", "manifest_invalid", message.to_string());
    validate_transfer_id(&manifest.transfer_id, "package_dir")
        .map_err(|_| bad("manifest transfer_id is invalid"))?;
    validate_id(&manifest.source_library_id, "package_dir")
        .map_err(|_| bad("manifest source_library_id is invalid"))?;
    validate_id(&manifest.target_library_id, "package_dir")
        .map_err(|_| bad("manifest target_library_id is invalid"))?;
    validate_id(&manifest.asset_id, "package_dir")
        .map_err(|_| bad("manifest asset_id is invalid"))?;
    if manifest.metadata_revision < 1 {
        return Err(bad("manifest metadata_revision is invalid"));
    }
    if manifest.asset.lifecycle != LifecycleState::Active {
        return Err(bad("manifest asset lifecycle must be active"));
    }
    if manifest.asset.metadata.revision != manifest.metadata_revision {
        return Err(bad("manifest metadata revision mismatch"));
    }
    if manifest.versions.is_empty() {
        return Err(bad("manifest has no versions"));
    }
    crate::assets::placement::validate_placement_path(
        &manifest.asset.placement.path,
        "placement.path",
    )
    .map_err(|_| bad("manifest placement is invalid"))?;
    if manifest.asset.created_at.is_empty() || manifest.asset.updated_at.is_empty() {
        return Err(bad("manifest asset timestamps are empty"));
    }
    if manifest.exported_at.is_empty() {
        return Err(bad("manifest exported_at is empty"));
    }
    let mut version_ids = BTreeSet::new();
    let mut version_numbers = BTreeSet::new();
    for version in &manifest.versions {
        if version.version_id.is_empty() || version.version_number < 1 {
            return Err(bad("manifest version identity is invalid"));
        }
        if !version_ids.insert(version.version_id.clone())
            || !version_numbers.insert(version.version_number)
        {
            return Err(bad("manifest has duplicate version identity"));
        }
        if version.created_at.is_empty() {
            return Err(bad("manifest version created_at is empty"));
        }
        validate_version_package(version)
            .map_err(|_| bad("manifest version structure is invalid"))?;
    }
    if !version_ids.contains(&manifest.source_version_id) {
        return Err(bad("manifest source_version_id is not in versions"));
    }
    let metadata = &manifest.asset.metadata;
    if metadata.revision < 1 {
        return Err(bad("manifest metadata revision is invalid"));
    }
    if metadata.history.is_empty() {
        return Err(bad("manifest metadata history is empty"));
    }
    let mut history_revision = 0u64;
    for entry in &metadata.history {
        if entry.revision < 1 || entry.revision <= history_revision {
            return Err(bad("manifest metadata history revisions are not ascending"));
        }
        history_revision = entry.revision;
    }
    if history_revision != metadata.revision {
        return Err(bad(
            "manifest metadata history does not reach metadata_revision",
        ));
    }
    let allowed_sources = [
        "title",
        "summary",
        "description",
        "category",
        "series",
        "applicable_scenes",
        "avoid_scenes",
        "notes",
        "tags",
        "relations",
        "collections",
    ];
    for field in metadata.field_sources.keys() {
        if !allowed_sources.contains(&field.as_str()) {
            return Err(bad("manifest metadata field source is invalid"));
        }
    }
    let mut relation_keys = BTreeSet::new();
    for relation in &manifest.asset.relations {
        if relation.kind == RelationKind::Unknown || relation.asset_id.is_empty() {
            return Err(bad("manifest relation is invalid"));
        }
        if !relation_keys.insert((relation.kind.as_str(), relation.asset_id.clone())) {
            return Err(bad("manifest has duplicate relation"));
        }
    }
    let mut collection_names = BTreeSet::new();
    for collection in &manifest.asset.collections {
        if collection.name.is_empty()
            || collection.name.chars().count() > 256
            || !collection_names.insert(collection.name.clone())
        {
            return Err(bad("manifest collection is invalid"));
        }
        if collection.created_at.is_empty() || collection.updated_at.is_empty() {
            return Err(bad("manifest collection timestamps are empty"));
        }
    }
    validate_package_rights(&manifest.asset.rights)
        .map_err(|_| bad("manifest rights are invalid"))?;
    Ok(())
}

fn validate_version_package(version: &PackageVersion) -> Result<(), ApiError> {
    let bad = |reason: &str| invalid("package_dir", reason, "invalid version package");
    if version.file_refs.is_empty() {
        return Err(bad("manifest_invalid"));
    }
    let mut roles = BTreeSet::new();
    let mut positions = BTreeSet::new();
    let mut has_primary = false;
    for file_ref in &version.file_refs {
        if file_ref.name.is_empty()
            || file_ref.mime.is_empty()
            || !is_digest(&file_ref.blob_sha256)
            || !positions.insert(file_ref.position)
            || !roles.insert((assets::role_as_str(file_ref.role), file_ref.ordinal))
        {
            return Err(bad("manifest_invalid"));
        }
        if let Some(path) = &file_ref.relative_path {
            validate_package_relative_path(path)?;
        }
        if file_ref.role == shiori_api::FileRole::Primary {
            has_primary = true;
        }
    }
    if !has_primary {
        return Err(bad("manifest_invalid"));
    }
    let frame_keys: BTreeSet<&str> = version
        .frame_map
        .frames
        .iter()
        .map(|frame| frame.key.as_str())
        .collect();
    if frame_keys.len() != version.frame_map.frames.len() {
        return Err(bad("manifest_invalid"));
    }
    for frame in &version.frame_map.frames {
        if frame.key.is_empty()
            || !roles.contains(&(
                assets::role_as_str(frame.source_file),
                frame.source_file_ordinal,
            ))
        {
            return Err(bad("manifest_invalid"));
        }
        if frame.rect.width == 0 || frame.rect.height == 0 {
            return Err(bad("manifest_invalid"));
        }
    }
    let mut sequence_names = BTreeSet::new();
    for sequence in &version.sequences {
        if sequence.name.is_empty() || !sequence_names.insert(sequence.name.clone()) {
            return Err(bad("manifest_invalid"));
        }
        for frame_key in &sequence.frames {
            if !frame_keys.contains(frame_key.as_str()) {
                return Err(bad("manifest_invalid"));
            }
        }
    }
    if let Some(default_sequence) = &version.default_sequence
        && !sequence_names.contains(default_sequence)
    {
        return Err(bad("manifest_invalid"));
    }
    Ok(())
}

fn validate_package_rights(rights: &PackageRights) -> Result<(), ApiError> {
    let bad = || invalid("package_dir", "manifest_invalid", "invalid package rights");
    if rights.revision < 1 || rights.updated_at.is_empty() {
        return Err(bad());
    }
    if rights.fields.len() != RightsField::ALL.len() {
        return Err(bad());
    }
    for field in RightsField::ALL {
        if !rights.fields.contains_key(field.as_str()) {
            return Err(bad());
        }
    }
    let mut revision = 0u64;
    for entry in &rights.history {
        if entry.revision < 1 || entry.revision <= revision || entry.at.is_empty() {
            return Err(bad());
        }
        revision = entry.revision;
    }
    if rights.history.is_empty() || revision != rights.revision {
        return Err(bad());
    }
    Ok(())
}

fn strip_volatile_manifest_fields(value: &mut Value) {
    if let Some(object) = value.as_object_mut() {
        object.remove("exported_at");
        object.remove("package_digest");
    }
}

fn collect_value_differences(prefix: &str, left: &Value, right: &Value, out: &mut Vec<String>) {
    match (left, right) {
        (Value::Object(left_map), Value::Object(right_map)) => {
            let mut keys: BTreeSet<&String> = left_map.keys().collect();
            keys.extend(right_map.keys());
            for key in keys {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                match (left_map.get(key), right_map.get(key)) {
                    (Some(left_value), Some(right_value)) => {
                        collect_value_differences(&path, left_value, right_value, out);
                    }
                    _ => out.push(path),
                }
            }
        }
        (Value::Array(left_items), Value::Array(right_items)) => {
            if left_items.len() != right_items.len() {
                out.push(if prefix.is_empty() {
                    "manifest".to_string()
                } else {
                    prefix.to_string()
                });
            } else {
                for (index, (left_value, right_value)) in
                    left_items.iter().zip(right_items.iter()).enumerate()
                {
                    let item_prefix = if prefix.is_empty() {
                        index.to_string()
                    } else {
                        format!("{prefix}[{index}]")
                    };
                    collect_value_differences(&item_prefix, left_value, right_value, out);
                }
            }
        }
        _ => {
            if left != right {
                out.push(if prefix.is_empty() {
                    "manifest".to_string()
                } else {
                    prefix.to_string()
                });
            }
        }
    }
}

/// Complete source-contract comparison for an existing package manifest.
/// Volatile fields (`exported_at`, `package_digest`) are excluded so an
/// unchanged source can reuse its package idempotently, while any placement,
/// rights, metadata or version change is reported as a stable diff path.
pub(super) fn manifest_source_changes(
    expected: &TransferManifest,
    current: &TransferManifest,
) -> Result<Vec<String>, ApiError> {
    let mut expected_value = serde_json::to_value(expected)
        .map_err(|error| crate::storage::db::internal_error("transfer manifest encode", error))?;
    let mut current_value = serde_json::to_value(current)
        .map_err(|error| crate::storage::db::internal_error("transfer manifest encode", error))?;
    strip_volatile_manifest_fields(&mut expected_value);
    strip_volatile_manifest_fields(&mut current_value);
    let mut changes = Vec::new();
    collect_value_differences("", &expected_value, &current_value, &mut changes);
    Ok(changes)
}
