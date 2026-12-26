//! `admin.backup.verify`: read-only inspection of a self-contained backup.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self};
use std::io::{self};
use std::path::Path;

use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use shiori_api::{ApiError, BackupIssue, BackupVerifyParams, BackupVerifyResult, ErrorCode};

use super::create::parse_params;
use super::inspect_catalog::inspect_catalog;
use super::io::{hash_file, invalid, log_io_error};
use super::{BackupManifest, EXCLUDES, LibraryMeta};
use crate::process::auth::sha256_hex;
use crate::process::state::CoreState;
use crate::storage::canonical_json::canonical_json_bytes;
use crate::storage::db::CURRENT_SCHEMA_VERSION;

// ---------------------------------------------------------------------------
// admin.backup.verify
// ---------------------------------------------------------------------------
pub(crate) fn verify(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    let _ = state;
    match verify_inner(values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn verify_inner(values: &Value) -> Result<Value, ApiError> {
    let parsed: BackupVerifyParams = parse_params(values, &["path"], "backup verify params")?;
    if parsed.path.is_empty() {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    }
    let path = Path::new(&parsed.path);
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
        }
        Err(error) => {
            log_io_error("backup verify path", error);
            return Err(invalid(
                "path",
                "not_readable",
                "backup path is not readable",
            ));
        }
    };
    if metadata.file_type().is_symlink() {
        // The backup directory itself may be reached through a symlink on
        // platforms where callers mount it; verify its target as a directory.
        match fs::metadata(path) {
            Ok(target_meta) if target_meta.is_dir() => {}
            _ => {
                return Err(invalid(
                    "path",
                    "not_directory",
                    "backup path must be a directory",
                ));
            }
        }
    } else if !metadata.is_dir() {
        return Err(invalid(
            "path",
            "not_directory",
            "backup path must be a directory",
        ));
    }
    if fs::read_dir(path).is_err() {
        return Err(invalid(
            "path",
            "not_readable",
            "backup path is not readable",
        ));
    }
    let inspection = inspect_backup(path)?;
    serde_json::to_value(&inspection.result)
        .map_err(|error| crate::storage::db::internal_error("backup verify result encode", error))
}

pub(super) struct BackupInspection {
    pub(super) result: BackupVerifyResult,
    pub(super) manifest: Option<BackupManifest>,
    pub(super) library_meta: Option<LibraryMeta>,
}

pub(super) enum ReadFileError {
    Missing,
    Unreadable,
}

pub(super) fn read_regular_file(path: &Path) -> Result<Vec<u8>, ReadFileError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(ReadFileError::Unreadable);
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(ReadFileError::Missing);
        }
        Err(_) => return Err(ReadFileError::Unreadable),
    }
    fs::read(path).map_err(|_| ReadFileError::Unreadable)
}

pub(super) fn push_issue(issues: &mut Vec<BackupIssue>, code: &str, detail: Option<String>) {
    let issue = BackupIssue {
        code: code.to_string(),
        detail,
    };
    if !issues.iter().any(|existing| existing == &issue) {
        issues.push(issue);
    }
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub(super) fn inspect_backup(path: &Path) -> Result<BackupInspection, ApiError> {
    let mut issues: Vec<BackupIssue> = Vec::new();
    let mut snapshot_sha: Option<String> = None;
    let mut manifest: Option<BackupManifest> = None;

    let manifest_bytes = match read_regular_file(&path.join("backup.json")) {
        Ok(bytes) => Some(bytes),
        Err(ReadFileError::Missing) => {
            push_issue(&mut issues, "manifest_missing", None);
            None
        }
        Err(ReadFileError::Unreadable) => {
            push_issue(&mut issues, "manifest_unreadable", None);
            None
        }
    };
    if let Some(bytes) = manifest_bytes {
        snapshot_sha = Some(sha256_hex(&bytes));
        match serde_json::from_slice::<Value>(&bytes) {
            Err(error) => {
                push_issue(
                    &mut issues,
                    "manifest_invalid_json",
                    Some(error.to_string()),
                );
            }
            Ok(value) => {
                let canonical = canonical_json_bytes(&value).ok();
                if canonical.as_deref() != Some(bytes.as_slice()) {
                    push_issue(&mut issues, "manifest_not_canonical", None);
                }
                match value.get("schema") {
                    Some(Value::String(schema)) if schema == shiori_api::BACKUP_MANIFEST_SCHEMA => {
                        match serde_json::from_value::<BackupManifest>(value) {
                            Ok(parsed) => {
                                validate_manifest_shape(&parsed, &mut issues);
                                manifest = Some(parsed);
                            }
                            Err(error) => {
                                push_issue(
                                    &mut issues,
                                    "manifest_invalid_json",
                                    Some(error.to_string()),
                                );
                            }
                        }
                    }
                    Some(Value::String(_)) => {
                        push_issue(&mut issues, "manifest_schema_unsupported", None);
                    }
                    _ => {
                        push_issue(
                            &mut issues,
                            "manifest_invalid_json",
                            Some("manifest schema field is missing or invalid".to_string()),
                        );
                    }
                }
            }
        }
    }

    let mut library_meta: Option<LibraryMeta> = None;
    let library_meta_path = path.join("library.json");
    match read_regular_file(&library_meta_path) {
        Ok(bytes) => {
            let meta_sha = sha256_hex(&bytes);
            if let Some(manifest) = &manifest
                && manifest.library_meta_sha256 != meta_sha
            {
                push_issue(&mut issues, "library_meta_sha256_mismatch", None);
            }
            match serde_json::from_slice::<LibraryMeta>(&bytes) {
                Ok(meta) => {
                    let valid = uuid::Uuid::parse_str(&meta.library_id).is_ok()
                        && meta.schema_version >= 1
                        && !meta.created_at.is_empty();
                    if !valid {
                        push_issue(
                            &mut issues,
                            "library_meta_mismatch",
                            Some("library.json fields are invalid".to_string()),
                        );
                    } else {
                        if meta.schema_version > CURRENT_SCHEMA_VERSION {
                            push_issue(&mut issues, "schema_newer_than_supported", None);
                        }
                        if let Some(manifest) = &manifest
                            && (manifest.library_id != meta.library_id
                                || manifest.library_schema_version != meta.schema_version)
                        {
                            push_issue(
                                &mut issues,
                                "library_meta_mismatch",
                                Some("library.json does not match backup manifest".to_string()),
                            );
                        }
                        library_meta = Some(meta);
                    }
                }
                Err(error) => {
                    push_issue(
                        &mut issues,
                        "library_meta_mismatch",
                        Some(format!("library.json is invalid: {error}")),
                    );
                }
            }
        }
        Err(ReadFileError::Missing) => {
            push_issue(&mut issues, "library_meta_missing", None);
        }
        Err(ReadFileError::Unreadable) => {
            push_issue(
                &mut issues,
                "library_meta_mismatch",
                Some("library.json is not a regular readable file".to_string()),
            );
        }
    }

    let catalog_path = path.join("catalog.db");
    let catalog_meta = fs::symlink_metadata(&catalog_path);
    match catalog_meta {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            push_issue(&mut issues, "catalog_missing", None);
        }
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            push_issue(
                &mut issues,
                "catalog_integrity_failed",
                Some("catalog.db is not a regular file".to_string()),
            );
        }
        Ok(_) => {
            match hash_file(&catalog_path) {
                Ok((sha, _)) => {
                    if let Some(manifest) = &manifest
                        && manifest.catalog_sha256 != sha
                    {
                        push_issue(&mut issues, "catalog_sha256_mismatch", None);
                    }
                }
                Err(error) => {
                    log_io_error("backup verify catalog hash", error);
                    push_issue(
                        &mut issues,
                        "catalog_integrity_failed",
                        Some("failed to read catalog.db".to_string()),
                    );
                }
            }
            match Connection::open_with_flags(
                &catalog_path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            ) {
                Ok(conn) => {
                    inspect_catalog(&conn, manifest.as_ref(), library_meta.as_ref(), &mut issues);
                }
                Err(error) => {
                    push_issue(
                        &mut issues,
                        "catalog_integrity_failed",
                        Some(format!("failed to open catalog.db: {error}")),
                    );
                }
            }
        }
        Err(error) => {
            log_io_error("backup verify catalog inspect", error);
            push_issue(
                &mut issues,
                "catalog_integrity_failed",
                Some("failed to inspect catalog.db".to_string()),
            );
        }
    }

    if let Some(manifest) = &manifest {
        inspect_blobs(path, manifest, &mut issues);
        inspect_counts(&mut issues, manifest, &path.join("catalog.db"));
    }

    let result = BackupVerifyResult {
        valid: issues.is_empty(),
        backup_id: manifest.as_ref().map(|m| m.backup_id.clone()),
        library_id: manifest.as_ref().map(|m| m.library_id.clone()),
        library_schema_version: manifest.as_ref().map(|m| m.library_schema_version),
        snapshot_sha256: snapshot_sha,
        blob_count: manifest.as_ref().map(|m| m.blobs.len() as u64),
        issues,
    };
    Ok(BackupInspection {
        result,
        manifest,
        library_meta,
    })
}

fn validate_manifest_shape(manifest: &BackupManifest, issues: &mut Vec<BackupIssue>) {
    if uuid::Uuid::parse_str(&manifest.backup_id).is_err() {
        push_issue(
            issues,
            "manifest_invalid_json",
            Some("backup_id must be a lowercase UUID".to_string()),
        );
    }
    if uuid::Uuid::parse_str(&manifest.library_id).is_err() {
        push_issue(
            issues,
            "manifest_invalid_json",
            Some("library_id must be a lowercase UUID".to_string()),
        );
    }
    if manifest.library_schema_version < 1 {
        push_issue(
            issues,
            "manifest_invalid_json",
            Some("library_schema_version must be positive".to_string()),
        );
    }
    if manifest.library_schema_version > CURRENT_SCHEMA_VERSION {
        push_issue(issues, "schema_newer_than_supported", None);
    }
    let expected: Vec<String> = EXCLUDES.iter().map(|v| v.to_string()).collect();
    if manifest.excludes != expected {
        push_issue(
            issues,
            "manifest_invalid_json",
            Some("excludes must match the backup layout".to_string()),
        );
    }
    let mut previous: Option<&str> = None;
    let mut seen = BTreeSet::new();
    for blob in &manifest.blobs {
        if !is_sha256_hex(&blob.sha256) {
            push_issue(
                issues,
                "blob_list_mismatch",
                Some(format!("invalid blob hash `{}`", blob.sha256)),
            );
        }
        if !seen.insert(blob.sha256.as_str()) {
            push_issue(
                issues,
                "blob_list_mismatch",
                Some(format!("duplicate blob hash `{}`", blob.sha256)),
            );
        }
        if let Some(prev) = previous
            && blob.sha256.as_str() <= prev
        {
            push_issue(
                issues,
                "blob_list_mismatch",
                Some("blob list is not sorted by sha256 ascending".to_string()),
            );
        }
        previous = Some(&blob.sha256);
    }
}

pub(super) fn inspect_catalog_references(
    conn: &Connection,
    manifest: &BackupManifest,
    missing_tables: &[&str],
    issues: &mut Vec<BackupIssue>,
) {
    if !missing_tables.is_empty() {
        push_issue(
            issues,
            "reference_integrity_failed",
            Some(format!(
                "catalog is missing required tables for reference checks: {}",
                missing_tables.join(", ")
            )),
        );
        return;
    }
    let counts: rusqlite::Result<u32> = conn.query_row(
        "SELECT
            (SELECT COUNT(*) FROM asset_versions v
             LEFT JOIN assets a ON a.asset_id = v.asset_id
             WHERE a.asset_id IS NULL)
            + (SELECT COUNT(*) FROM version_file_refs f
               LEFT JOIN asset_versions v ON v.version_id = f.version_id
               WHERE v.version_id IS NULL)
            + (SELECT COUNT(*) FROM assets a
               LEFT JOIN asset_versions v ON v.version_id = a.current_version_id
               WHERE a.lifecycle IN ('active', 'trashed')
                 AND (a.current_version_id IS NULL OR v.asset_id IS NULL OR v.asset_id != a.asset_id))",
        [],
        |row| row.get(0),
    );
    match counts {
        Ok(0) => {}
        Ok(_) => push_issue(issues, "reference_integrity_failed", None),
        Err(error) => {
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!("reference query failed: {error}")),
            );
            return;
        }
    }
    let mut blob_sizes: BTreeMap<&str, u64> = BTreeMap::new();
    for blob in &manifest.blobs {
        blob_sizes.entry(&blob.sha256).or_insert(blob.size_bytes);
    }
    let mut statement = match conn.prepare(
        "SELECT DISTINCT f.blob_sha256, f.size_bytes
         FROM version_file_refs f
         JOIN asset_versions v ON v.version_id = f.version_id
         JOIN assets a ON a.asset_id = v.asset_id
         WHERE a.lifecycle IN ('active', 'trashed')",
    ) {
        Ok(statement) => statement,
        Err(error) => {
            push_issue(
                issues,
                "catalog_integrity_failed",
                Some(format!("reference query failed: {error}")),
            );
            return;
        }
    };
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    match rows {
        Ok(rows) => {
            for (sha, size) in rows {
                let size = size.max(0) as u64;
                match blob_sizes.get(sha.as_str()) {
                    None => push_issue(
                        issues,
                        "reference_integrity_failed",
                        Some(format!(
                            "blob {sha} referenced by a non-purged asset is not in the manifest"
                        )),
                    ),
                    Some(manifest_size) if *manifest_size != size => push_issue(
                        issues,
                        "reference_integrity_failed",
                        Some(format!(
                            "blob {sha} size {size} does not match manifest size {manifest_size}"
                        )),
                    ),
                    Some(_) => {}
                }
            }
        }
        Err(error) => push_issue(
            issues,
            "catalog_integrity_failed",
            Some(format!("reference query failed: {error}")),
        ),
    }
}

fn inspect_counts(issues: &mut Vec<BackupIssue>, manifest: &BackupManifest, catalog_path: &Path) {
    if manifest.counts.blobs != manifest.blobs.len() as u64 {
        push_issue(
            issues,
            "count_mismatch",
            Some(format!(
                "manifest counts.blobs {} does not match blob entries {}",
                manifest.counts.blobs,
                manifest.blobs.len()
            )),
        );
    }
    let total: u64 = manifest.blobs.iter().map(|blob| blob.size_bytes).sum();
    if manifest.counts.blob_bytes != total {
        push_issue(
            issues,
            "count_mismatch",
            Some(format!(
                "manifest counts.blob_bytes {} does not match blob sizes {total}",
                manifest.counts.blob_bytes
            )),
        );
    }
    let Ok(conn) = Connection::open_with_flags(
        catalog_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return;
    };
    let table_count = |table: &str| -> Option<u64> {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get::<_, i64>(0)
        })
        .ok()
        .map(|value| value.max(0) as u64)
    };
    for (label, table, expected) in [
        ("assets", "assets", manifest.counts.assets),
        ("versions", "asset_versions", manifest.counts.versions),
        ("file_refs", "version_file_refs", manifest.counts.file_refs),
    ] {
        match table_count(table) {
            Some(actual) if expected != actual => push_issue(
                issues,
                "count_mismatch",
                Some(format!(
                    "counts.{label} {expected} does not match catalog rows {actual}"
                )),
            ),
            Some(_) => {}
            None if expected != 0 => push_issue(
                issues,
                "count_mismatch",
                Some(format!(
                    "counts.{label} {expected} cannot be verified because table {table} is missing"
                )),
            ),
            None => {}
        }
    }
}

fn inspect_blobs(path: &Path, manifest: &BackupManifest, issues: &mut Vec<BackupIssue>) {
    let blobs_root = path.join("blobs");
    let mut expected_paths: BTreeSet<String> = BTreeSet::new();
    let mut expected_dirs: BTreeSet<String> = BTreeSet::new();
    for blob in &manifest.blobs {
        if !is_sha256_hex(&blob.sha256) {
            continue;
        }
        let relative = format!(
            "{}/{}/{}",
            &blob.sha256[..2],
            &blob.sha256[2..4],
            blob.sha256
        );
        expected_paths.insert(relative);
        expected_dirs.insert(blob.sha256[..2].to_string());
        expected_dirs.insert(format!("{}/{}", &blob.sha256[..2], &blob.sha256[2..4]));
    }

    let root_meta = fs::symlink_metadata(&blobs_root);
    let mut actual_files = 0u64;
    let mut actual_bytes = 0u64;
    match root_meta {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => push_issue(
            issues,
            "blob_list_mismatch",
            Some("blobs directory is not readable".to_string()),
        ),
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            push_issue(
                issues,
                "blob_list_mismatch",
                Some("blobs path is not a directory".to_string()),
            );
        }
        Ok(_) => {
            scan_blob_tree(
                &blobs_root,
                "",
                &expected_paths,
                &expected_dirs,
                &mut actual_files,
                &mut actual_bytes,
                issues,
            );
        }
    }
    if actual_files != manifest.counts.blobs || actual_bytes != manifest.counts.blob_bytes {
        push_issue(
            issues,
            "count_mismatch",
            Some(format!(
                "catalog blobs contain {actual_files} files / {actual_bytes} bytes, manifest expects {} / {}",
                manifest.counts.blobs, manifest.counts.blob_bytes
            )),
        );
    }
    for blob in &manifest.blobs {
        if !is_sha256_hex(&blob.sha256) {
            continue;
        }
        let relative = format!(
            "{}/{}/{}",
            &blob.sha256[..2],
            &blob.sha256[2..4],
            blob.sha256
        );
        let blob_path = blobs_root
            .join(&blob.sha256[..2])
            .join(&blob.sha256[2..4])
            .join(&blob.sha256);
        let meta = match fs::symlink_metadata(&blob_path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                push_issue(issues, "blob_missing", Some(relative.clone()));
                continue;
            }
            Err(_) => {
                push_issue(issues, "blob_missing", Some(relative.clone()));
                continue;
            }
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            push_issue(
                issues,
                "blob_list_mismatch",
                Some(format!("blob {relative} is not a regular file")),
            );
            continue;
        }
        if meta.len() != blob.size_bytes {
            push_issue(
                issues,
                "blob_size_mismatch",
                Some(format!(
                    "blob {} size {} does not match manifest {}",
                    blob.sha256,
                    meta.len(),
                    blob.size_bytes
                )),
            );
        }
        match hash_file(&blob_path) {
            Ok((sha, _)) if sha == blob.sha256 => {}
            Ok((sha, _)) => push_issue(
                issues,
                "blob_sha256_mismatch",
                Some(format!("blob {} hashed to {sha}", blob.sha256)),
            ),
            Err(_) => push_issue(
                issues,
                "blob_sha256_mismatch",
                Some(format!("blob {} is unreadable", blob.sha256)),
            ),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn scan_blob_tree(
    dir: &Path,
    relative_dir: &str,
    expected_paths: &BTreeSet<String>,
    expected_dirs: &BTreeSet<String>,
    actual_files: &mut u64,
    actual_bytes: &mut u64,
    issues: &mut Vec<BackupIssue>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        push_issue(
            issues,
            "blob_list_mismatch",
            Some(format!("directory blobs/{relative_dir} is unreadable")),
        );
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let relative = if relative_dir.is_empty() {
            name.clone()
        } else {
            format!("{relative_dir}/{name}")
        };
        let Ok(file_type) = entry.file_type() else {
            push_issue(
                issues,
                "blob_list_mismatch",
                Some(format!("path blobs/{relative} is unreadable")),
            );
            continue;
        };
        if file_type.is_symlink() {
            push_issue(
                issues,
                "blob_list_mismatch",
                Some(format!("path blobs/{relative} is a symbolic link")),
            );
            continue;
        }
        if file_type.is_dir() {
            if !expected_dirs.contains(&relative) {
                push_issue(
                    issues,
                    "blob_list_mismatch",
                    Some(format!("unexpected directory blobs/{relative}")),
                );
            }
            scan_blob_tree(
                &entry.path(),
                &relative,
                expected_paths,
                expected_dirs,
                actual_files,
                actual_bytes,
                issues,
            );
            continue;
        }
        if file_type.is_file() {
            if !expected_paths.contains(&relative) {
                push_issue(
                    issues,
                    "blob_list_mismatch",
                    Some(format!("unexpected file blobs/{relative}")),
                );
            }
            *actual_files += 1;
            *actual_bytes =
                actual_bytes.saturating_add(entry.metadata().map(|m| m.len()).unwrap_or(0));
            continue;
        }
        push_issue(
            issues,
            "blob_list_mismatch",
            Some(format!("unexpected entry blobs/{relative}")),
        );
    }
}
