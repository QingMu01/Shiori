//! Preflight checks for opening or creating a library directory.
//!
//! The shell never opens the catalog database or blobs; it only verifies the
//! directory shape and marker file so the UI can report a clear error before
//! spawning Core. Core remains authoritative for full library validation.

use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use shiori_api::ApiError;

use crate::core::errors::invalid_request;

fn absolute_library_path(path: &str) -> Result<PathBuf, ApiError> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err(invalid_request(
            "missing_field",
            "library_dir",
            "请选择素材库文件夹。",
        ));
    }
    if trimmed.contains('\0') {
        return Err(invalid_request(
            "invalid_value",
            "library_dir",
            "素材库路径包含无效字符。",
        ));
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err(invalid_request(
            "not_absolute",
            "library_dir",
            "素材库路径必须是绝对路径。",
        ));
    }
    Ok(path)
}

fn not_a_library() -> ApiError {
    invalid_request(
        "not_a_library",
        "library_dir",
        "该文件夹不是 Shiori 素材库。",
    )
}

pub(crate) fn preflight_open_library(path: &str) -> Result<PathBuf, ApiError> {
    let path = absolute_library_path(path)?;
    let metadata = fs::metadata(&path).map_err(|_| not_a_library())?;
    if !metadata.is_dir() {
        return Err(not_a_library());
    }
    let marker = path.join("library.json");
    let marker_metadata = fs::metadata(&marker).map_err(|_| not_a_library())?;
    if !marker_metadata.is_file() {
        return Err(not_a_library());
    }
    // Opening checks readability without reading catalog data or marker content.
    fs::File::open(&marker).map_err(|_| not_a_library())?;
    Ok(path)
}

pub(crate) fn preflight_create_library(path: &str) -> Result<PathBuf, ApiError> {
    let path = absolute_library_path(path)?;
    match fs::symlink_metadata(&path) {
        Ok(_) => {
            let metadata = fs::metadata(&path).map_err(|_| {
                invalid_request("not_directory", "library_dir", "目标路径不是文件夹。")
            })?;
            if !metadata.is_dir() {
                return Err(invalid_request(
                    "not_directory",
                    "library_dir",
                    "目标路径不是文件夹。",
                ));
            }
            if fs::symlink_metadata(path.join("library.json")).is_ok() {
                return Err(invalid_request(
                    "library_exists",
                    "library_dir",
                    "目标文件夹已经是 Shiori 素材库。",
                ));
            }
            let mut entries = fs::read_dir(&path).map_err(|error| {
                invalid_request(
                    "not_readable",
                    "library_dir",
                    format!("无法读取目标文件夹：{error}"),
                )
            })?;
            if entries.next().is_some() {
                return Err(invalid_request(
                    "target_not_empty",
                    "library_dir",
                    "目标文件夹不是空的，无法新建素材库。",
                ));
            }
            Ok(path)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(path),
        Err(error) => Err(invalid_request(
            "not_readable",
            "library_dir",
            format!("无法访问目标路径：{error}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::test_support::TempDir;

    fn detail<'a>(error: &'a ApiError, key: &str) -> Option<&'a str> {
        error.details.get(key).and_then(serde_json::Value::as_str)
    }

    #[test]
    fn opening_requires_absolute_directory_with_readable_marker() {
        let dir = TempDir::new("library-open");
        let missing = dir.path().join("missing");
        let err = preflight_open_library(&missing.to_string_lossy()).unwrap_err();
        assert_eq!(err.code, shiori_api::ErrorCode::InvalidRequest);
        assert_eq!(detail(&err, "field"), Some("library_dir"));
        assert_eq!(detail(&err, "reason"), Some("not_a_library"));

        let err = preflight_open_library("relative/library").unwrap_err();
        assert_eq!(detail(&err, "reason"), Some("not_absolute"));

        let err = preflight_open_library("  ").unwrap_err();
        assert_eq!(detail(&err, "reason"), Some("missing_field"));

        let empty = dir.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        let err = preflight_open_library(&empty.to_string_lossy()).unwrap_err();
        assert_eq!(detail(&err, "reason"), Some("not_a_library"));

        let file = dir.path().join("file.txt");
        fs::write(&file, b"x").unwrap();
        let err = preflight_open_library(&file.to_string_lossy()).unwrap_err();
        assert_eq!(detail(&err, "reason"), Some("not_a_library"));

        let library = dir.path().join("library");
        fs::create_dir_all(&library).unwrap();
        fs::write(library.join("library.json"), b"{}").unwrap();
        assert_eq!(
            preflight_open_library(&library.to_string_lossy()).unwrap(),
            library
        );

        fs::remove_file(library.join("library.json")).unwrap();
        fs::create_dir_all(library.join("library.json")).unwrap();
        let err = preflight_open_library(&library.to_string_lossy()).unwrap_err();
        assert_eq!(detail(&err, "reason"), Some("not_a_library"));
    }

    #[test]
    fn creating_accepts_missing_or_empty_and_rejects_occupied_targets() {
        let dir = TempDir::new("library-create");
        let fresh = dir.path().join("fresh");
        assert_eq!(
            preflight_create_library(&fresh.to_string_lossy()).unwrap(),
            fresh
        );

        let empty = dir.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        assert_eq!(
            preflight_create_library(&empty.to_string_lossy()).unwrap(),
            empty
        );

        let non_empty = dir.path().join("non-empty");
        fs::create_dir_all(&non_empty).unwrap();
        fs::write(non_empty.join("notes.txt"), b"x").unwrap();
        let err = preflight_create_library(&non_empty.to_string_lossy()).unwrap_err();
        assert_eq!(detail(&err, "field"), Some("library_dir"));
        assert_eq!(detail(&err, "reason"), Some("target_not_empty"));

        let library = dir.path().join("library");
        fs::create_dir_all(&library).unwrap();
        fs::write(library.join("library.json"), b"{}").unwrap();
        let err = preflight_create_library(&library.to_string_lossy()).unwrap_err();
        assert_eq!(detail(&err, "reason"), Some("library_exists"));

        let file = dir.path().join("file.txt");
        fs::write(&file, b"x").unwrap();
        let err = preflight_create_library(&file.to_string_lossy()).unwrap_err();
        assert_eq!(detail(&err, "reason"), Some("not_directory"));
        assert_eq!(detail(&err, "field"), Some("library_dir"));

        let err = preflight_create_library("relative/library").unwrap_err();
        assert_eq!(detail(&err, "reason"), Some("not_absolute"));
    }
}
