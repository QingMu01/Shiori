//! Path safety for package directories and relative package paths.

use std::fs::{self};
use std::io::{self};
use std::path::{Component, Path, PathBuf};

use shiori_api::ApiError;

use super::{MAX_PACKAGE_DIR_CHARS, MAX_RELATIVE_PATH_CHARS, invalid};
use crate::process::state::CoreState;

// ---------------------------------------------------------------------------
// Path safety
// ---------------------------------------------------------------------------
fn canonical_or_self(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn path_overlaps_any(candidate: &Path, forbidden: &[PathBuf]) -> bool {
    forbidden
        .iter()
        .any(|base| candidate == base || candidate.starts_with(base) || base.starts_with(candidate))
}

pub(super) fn validate_package_dir_path(
    state: &CoreState,
    raw: &str,
    must_exist: bool,
) -> Result<(PathBuf, bool), ApiError> {
    let base_error = |reason: &str, message: &str| invalid("package_dir", reason, message);
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_PACKAGE_DIR_CHARS {
        return Err(base_error(
            "invalid_package_dir",
            "package_dir must be a non-empty absolute path",
        ));
    }
    if trimmed.contains('\0') {
        return Err(base_error("invalid_package_dir", "package_dir is invalid"));
    }
    let path = Path::new(trimmed);
    if !path.is_absolute() {
        return Err(base_error(
            "not_absolute",
            "package_dir must be an absolute path",
        ));
    }
    for component in path.components() {
        match component {
            Component::ParentDir | Component::CurDir => {
                return Err(base_error(
                    "invalid_package_dir",
                    "package_dir must not contain . or .. segments",
                ));
            }
            Component::Normal(part) => {
                let Some(text) = part.to_str() else {
                    return Err(base_error(
                        "invalid_package_dir",
                        "package_dir path is not portable",
                    ));
                };
                if crate::storage::fsutil::portable_segment_invalid(text)
                    || crate::storage::fsutil::reserved_shiori_prefix(text)
                {
                    return Err(base_error(
                        "invalid_package_dir",
                        "package_dir path is not portable or uses a reserved name",
                    ));
                }
            }
            _ => {}
        }
    }
    let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
        return Err(base_error(
            "invalid_package_dir",
            "package_dir must not be a filesystem root",
        ));
    };
    if crate::storage::fsutil::portable_segment_invalid(file_name)
        || crate::storage::fsutil::reserved_shiori_prefix(file_name)
    {
        return Err(base_error(
            "invalid_package_dir",
            "package_dir name is not allowed",
        ));
    }
    let Some(parent) = path.parent() else {
        return Err(base_error(
            "invalid_package_dir",
            "package_dir has no parent directory",
        ));
    };
    // Reject symbolic links anywhere along the lexical parent chain so a
    // symlinked intermediate directory cannot redirect the package elsewhere.
    for ancestor in parent.ancestors() {
        if ancestor.as_os_str().is_empty() {
            continue;
        }
        match fs::symlink_metadata(ancestor) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(base_error(
                    "symlink_not_allowed",
                    "package_dir path contains a symbolic link",
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(base_error(
                    "parent_not_found",
                    "package_dir parent directory does not exist",
                ));
            }
            Err(_) => {
                return Err(base_error(
                    "parent_not_found",
                    "package_dir parent directory is not readable",
                ));
            }
        }
    }
    let parent_meta = fs::symlink_metadata(parent).map_err(|_| {
        base_error(
            "parent_not_found",
            "package_dir parent directory does not exist",
        )
    })?;
    if parent_meta.file_type().is_symlink() || !parent_meta.is_dir() {
        return Err(base_error(
            "parent_not_directory",
            "package_dir parent must be a real directory",
        ));
    }
    let parent_canonical = fs::canonicalize(parent).map_err(|_| {
        base_error(
            "parent_not_found",
            "package_dir parent directory is not readable",
        )
    })?;
    let candidate = parent_canonical.join(file_name);
    let library_canonical = canonical_or_self(state.library.root());
    let runtime_canonical = canonical_or_self(&state.runtime_dir);
    if path_overlaps_any(&candidate, &[library_canonical, runtime_canonical]) {
        return Err(base_error(
            "path_not_allowed",
            "package_dir must be outside the library and runtime directories",
        ));
    }
    match fs::symlink_metadata(&candidate) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(base_error(
                    "symlink_not_allowed",
                    "package_dir must not be a symbolic link",
                ));
            }
            if !meta.is_dir() {
                return Err(base_error(
                    "not_directory",
                    "package_dir must be a directory",
                ));
            }
            let canonical = fs::canonicalize(&candidate)
                .map_err(|_| base_error("invalid_package_dir", "package_dir is not readable"))?;
            if !canonical.starts_with(&parent_canonical) {
                return Err(base_error(
                    "path_not_allowed",
                    "package_dir escapes its parent directory",
                ));
            }
            Ok((canonical, true))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if must_exist {
                return Err(invalid(
                    "package_dir",
                    "package_not_found",
                    "package_dir does not exist",
                ));
            }
            Ok((candidate, false))
        }
        Err(_) => Err(base_error(
            "invalid_package_dir",
            "package_dir could not be inspected",
        )),
    }
}

pub(super) fn validate_package_relative_path(path: &str) -> Result<(), ApiError> {
    if path.is_empty()
        || path.chars().count() > MAX_RELATIVE_PATH_CHARS
        || path.contains('\0')
        || path.contains('\\')
        || path.starts_with('/')
    {
        return Err(invalid(
            "relative_path",
            "invalid_relative_path",
            "package relative path is invalid",
        ));
    }
    for segment in path.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.contains(':')
            || crate::storage::fsutil::portable_segment_invalid(segment)
            || crate::storage::fsutil::reserved_shiori_prefix(segment)
        {
            return Err(invalid(
                "relative_path",
                "invalid_relative_path",
                "package relative path is invalid",
            ));
        }
    }
    Ok(())
}
