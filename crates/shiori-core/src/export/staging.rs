//! Staging directories: fsync-backed writes, staging and cleanup helpers.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use shiori_api::{ApiError, ErrorCode, ExportManifest};
#[cfg(unix)]
use std::fs::File;

use super::deliveries::DeliveryRow;
use super::verify::{
    aggregate_verification_failures, missing_candidate_error, verification_error_from_output,
};
use crate::process::auth::sha256_hex;
use crate::process::state::CoreState;

pub(super) const STAGING_PREFIX: &str = ".shiori-export-";

pub(super) fn derived_export_job_dir(library_root: &Path, job_id: &str) -> PathBuf {
    library_root
        .join("derived")
        .join("jobs")
        .join("export")
        .join(job_id)
}

pub(super) fn cleanup_own_staging(target_path: &Path, delivery_id: &str) {
    if fs::symlink_metadata(target_path).is_ok() {
        return;
    }
    let Some(parent) = target_path.parent() else {
        return;
    };
    let staging = parent.join(format!("{STAGING_PREFIX}{delivery_id}.tmp"));
    if let Ok(meta) = fs::symlink_metadata(&staging) {
        if meta.is_dir() && !meta.file_type().is_symlink() {
            let _ = fs::remove_dir_all(&staging);
        } else {
            let _ = fs::remove_file(&staging);
        }
    }
}

pub(super) fn cleanup_working_dirs(state: &CoreState, job_id: &str, delivery: &DeliveryRow) {
    let _ = fs::remove_dir_all(derived_export_job_dir(state.library.root(), job_id));
    cleanup_own_staging(Path::new(&delivery.target_path), &delivery.delivery_id);
}

pub(super) fn safe_manifest_relative(path: &str) -> Option<PathBuf> {
    if path.is_empty() || path.starts_with('/') {
        return None;
    }
    let mut output = PathBuf::new();
    for segment in path.split('/') {
        if crate::storage::fsutil::portable_segment_invalid(segment)
            || crate::storage::fsutil::reserved_shiori_prefix(segment)
        {
            return None;
        }
        output.push(segment);
    }
    Some(output)
}

fn sync_dir(path: &Path) {
    #[cfg(unix)]
    {
        if let Ok(dir) = File::open(path) {
            let _ = dir.sync_all();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn sync_tree_dirs(root: &Path) {
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            if let Ok(file_type) = entry.file_type()
                && file_type.is_dir()
                && !file_type.is_symlink()
            {
                sync_tree_dirs(&entry.path());
            }
        }
    }
    sync_dir(root);
}

fn write_staging_file(staging_root: &Path, relative: &Path, bytes: &[u8]) -> Result<(), ApiError> {
    let path = staging_root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            crate::storage::db::internal_error("export staging dir", format!("failed: {error}"))
        })?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    let mut file = options.open(&path).map_err(|error| {
        crate::storage::db::internal_error("export staging create", format!("{error}"))
    })?;
    file.write_all(bytes).map_err(|error| {
        crate::storage::db::internal_error("export staging write", format!("{error}"))
    })?;
    file.sync_all().map_err(|error| {
        crate::storage::db::internal_error("export staging sync", format!("{error}"))
    })?;
    Ok(())
}

pub(super) fn stage_export_dir(
    staging: &Path,
    outputs_dir: &Path,
    manifest: &ExportManifest,
    manifest_bytes: &[u8],
    manifest_sha256: &str,
) -> Result<(), ApiError> {
    let mut failures: Vec<ApiError> = Vec::new();
    'items: for item in &manifest.items {
        for output in &item.outputs {
            let Some(relative) = safe_manifest_relative(&output.path) else {
                failures.push(verification_error_from_output(
                    item.index,
                    &item.source.asset_id,
                    &output.path,
                    "path",
                ));
                continue 'items;
            };
            let candidate = outputs_dir.join(&relative);
            let meta = match fs::symlink_metadata(&candidate) {
                Ok(meta) => meta,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    failures.push(missing_candidate_error(item, &output.path, &error));
                    continue 'items;
                }
                Err(error) => {
                    return Err(crate::storage::db::internal_error(
                        "export candidate inspect",
                        format!("{error}"),
                    ));
                }
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                failures.push(verification_error_from_output(
                    item.index,
                    &item.source.asset_id,
                    &output.path,
                    "file_type",
                ));
                continue 'items;
            }
            let bytes = match fs::read(&candidate) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    failures.push(missing_candidate_error(item, &output.path, &error));
                    continue 'items;
                }
                Err(error) => {
                    return Err(crate::storage::db::internal_error(
                        "export candidate read",
                        format!("{error}"),
                    ));
                }
            };
            if bytes.len() as u64 != output.size_bytes || sha256_hex(&bytes) != output.sha256 {
                failures.push(verification_error_from_output(
                    item.index,
                    &item.source.asset_id,
                    &output.path,
                    "sha256",
                ));
                continue 'items;
            }
            write_staging_file(staging, &relative, &bytes)?;
            let written = fs::read(staging.join(&relative)).map_err(|error| {
                crate::storage::db::internal_error("export staging read", format!("{error}"))
            })?;
            if written.len() as u64 != output.size_bytes || sha256_hex(&written) != output.sha256 {
                return Err(ApiError::new(
                    ErrorCode::Internal,
                    "export staging verification failed",
                ));
            }
        }
    }
    if !failures.is_empty() {
        return Err(aggregate_verification_failures(failures));
    }
    let manifest_relative = Path::new("manifest.json");
    write_staging_file(staging, manifest_relative, manifest_bytes)?;
    let written_manifest = fs::read(staging.join(manifest_relative)).map_err(|error| {
        crate::storage::db::internal_error("manifest read back", format!("{error}"))
    })?;
    if written_manifest != manifest_bytes || sha256_hex(&written_manifest) != manifest_sha256 {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "export manifest read-back verification failed",
        ));
    }
    sync_tree_dirs(staging);
    if let Some(parent) = staging.parent() {
        sync_dir(parent);
    }
    Ok(())
}
