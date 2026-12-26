//! Validation of absolute backup destinations and fresh restore targets.

use std::fs::{self};
use std::io::{self};
use std::path::{Component, Path, PathBuf};

use shiori_api::{ApiError, ErrorCode};

use super::io::{conflict, invalid, log_io_error, probe_writable};

fn overlaps(path: &Path, other: &Path) -> Result<bool, ApiError> {
    crate::storage::fsutil::paths_overlap(path, other).map_err(|error| {
        log_io_error("paths_overlap", error);
        ApiError::new(ErrorCode::Internal, "failed to compare paths")
    })
}

pub(super) struct ValidatedTarget {
    pub(super) target: PathBuf,
    pub(super) parent: PathBuf,
}

fn invalid_absolute_path_component(path: &Path) -> bool {
    path.components().any(|component| match component {
        Component::Normal(part) => part.to_str().is_none_or(|text| {
            crate::storage::fsutil::portable_segment_invalid(text)
                || crate::storage::fsutil::reserved_shiori_prefix(text)
        }),
        _ => false,
    })
}

pub(super) fn validate_backup_destination(
    raw: &str,
    library_root: &Path,
    runtime_dir: &Path,
) -> Result<ValidatedTarget, ApiError> {
    if raw.contains('\0') || !Path::new(raw).is_absolute() {
        return Err(invalid(
            "destination",
            "path_not_allowed",
            "destination must be an absolute path",
        ));
    }
    let parsed = Path::new(raw);
    if invalid_absolute_path_component(parsed) {
        return Err(invalid(
            "destination",
            "path_not_allowed",
            "destination path is not portable",
        ));
    }
    let Some(file_name) = parsed.file_name() else {
        return Err(invalid(
            "destination",
            "path_not_allowed",
            "destination must not be a filesystem root",
        ));
    };
    let Some(raw_parent) = parsed.parent() else {
        return Err(invalid(
            "destination",
            "path_not_allowed",
            "destination must not be a filesystem root",
        ));
    };
    let parent_meta = match fs::metadata(raw_parent) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(invalid(
                "destination",
                "parent_not_found",
                "destination parent directory does not exist",
            ));
        }
        Err(error) => {
            log_io_error("backup destination parent", error);
            return Err(invalid(
                "destination",
                "not_writable",
                "destination parent directory is not accessible",
            ));
        }
    };
    if !parent_meta.is_dir() {
        return Err(invalid(
            "destination",
            "parent_not_found",
            "destination parent is not a directory",
        ));
    }
    let parent = fs::canonicalize(raw_parent).map_err(|error| {
        log_io_error("backup destination parent canonicalize", error);
        invalid(
            "destination",
            "not_writable",
            "destination parent directory is not accessible",
        )
    })?;
    if parent.parent().is_none() {
        // The parent of a filesystem root has no parent; a new child of the
        // root is still a normal destination, so only reject when the target
        // itself has no name (handled above).
    }
    let target = parent.join(file_name);
    if fs::symlink_metadata(&target).is_ok() {
        return Err(conflict(
            "backup_destination_exists",
            "backup destination already exists",
        ));
    }
    if overlaps(&target, library_root)? || overlaps(&target, runtime_dir)? {
        return Err(invalid(
            "destination",
            "path_not_allowed",
            "backup destination must not overlap the library or runtime directory",
        ));
    }
    probe_writable(&parent, "destination")?;
    Ok(ValidatedTarget { target, parent })
}

pub(super) fn validate_restore_target(
    raw: &str,
    library_root: &Path,
    runtime_dir: &Path,
    backup_path: &Path,
) -> Result<ValidatedTarget, ApiError> {
    let invalid_path = || invalid("target_path", "invalid_path", "target path is invalid");
    if raw.contains('\0') {
        return Err(invalid_path());
    }
    let parsed = Path::new(raw);
    if !parsed.is_absolute() {
        return Err(invalid_path());
    }
    let Some(file_name) = parsed.file_name() else {
        return Err(invalid_path());
    };
    let components: Vec<Component<'_>> = parsed.components().collect();
    let mut current = PathBuf::new();
    let mut last_normal_seen = false;
    for (index, component) in components.iter().enumerate() {
        if matches!(component, Component::CurDir | Component::ParentDir) {
            return Err(invalid_path());
        }
        if let Component::Normal(part) = component {
            let Some(text) = part.to_str() else {
                return Err(invalid_path());
            };
            if crate::storage::fsutil::portable_segment_invalid(text)
                || crate::storage::fsutil::reserved_shiori_prefix(text)
            {
                return Err(invalid_path());
            }
        }
        current.push(component.as_os_str());
        if matches!(component, Component::Prefix(_) | Component::RootDir) {
            continue;
        }
        last_normal_seen = index + 1 == components.len();
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(invalid(
                        "target_path",
                        "symlink_not_allowed",
                        "target path must not contain symbolic links",
                    ));
                }
                if last_normal_seen {
                    return Err(conflict("target_exists", "restore target already exists"));
                }
                if !meta.is_dir() {
                    return Err(invalid(
                        "target_path",
                        "parent_not_found",
                        "target parent path component is not a directory",
                    ));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if !last_normal_seen {
                    return Err(invalid(
                        "target_path",
                        "parent_not_found",
                        "target parent directory does not exist",
                    ));
                }
            }
            Err(error) => {
                log_io_error("restore target inspect", error);
                return Err(invalid(
                    "target_path",
                    "not_writable",
                    "target path is not accessible",
                ));
            }
        }
    }
    if !last_normal_seen {
        return Err(invalid_path());
    }
    let raw_parent = parsed.parent().ok_or_else(invalid_path)?;
    let parent_meta = fs::metadata(raw_parent).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            invalid(
                "target_path",
                "parent_not_found",
                "target parent directory does not exist",
            )
        } else {
            log_io_error("restore target parent", error);
            invalid(
                "target_path",
                "not_writable",
                "target parent directory is not accessible",
            )
        }
    })?;
    if !parent_meta.is_dir() {
        return Err(invalid(
            "target_path",
            "parent_not_found",
            "target parent is not a directory",
        ));
    }
    let parent = fs::canonicalize(raw_parent).map_err(|error| {
        log_io_error("restore target parent canonicalize", error);
        invalid(
            "target_path",
            "not_writable",
            "target parent directory is not accessible",
        )
    })?;
    if parent.parent().is_none() && file_name.is_empty() {
        return Err(invalid_path());
    }
    let target = parent.join(file_name);
    match fs::symlink_metadata(&target) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(invalid(
                "target_path",
                "symlink_not_allowed",
                "target path must not be a symbolic link",
            ));
        }
        Ok(_) => return Err(conflict("target_exists", "restore target already exists")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            log_io_error("restore target inspect", error);
            return Err(invalid(
                "target_path",
                "not_writable",
                "target path is not accessible",
            ));
        }
    }
    if overlaps(&target, library_root)?
        || overlaps(&target, runtime_dir)?
        || overlaps(&target, backup_path)?
    {
        return Err(invalid(
            "target_path",
            "path_not_allowed",
            "restore target must not overlap the library, runtime or backup directory",
        ));
    }
    probe_writable(&parent, "target_path")?;
    Ok(ValidatedTarget { target, parent })
}
