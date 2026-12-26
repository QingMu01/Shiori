//! Private, fsync-backed file operations shared by backup creation and restore.

use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::io::Write;
use std::io::{self};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use serde_json::Value;
use shiori_api::{ApiError, ErrorCode};

pub(super) fn ops_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

pub(super) fn invalid(field: &str, reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

pub(super) fn conflict(reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message).with_detail("reason", reason)
}

pub(super) fn log_io_error(context: &'static str, error: impl std::fmt::Display) {
    crate::process::log::error(
        "backup_io_error",
        &[
            ("context", Value::String(context.to_string())),
            ("detail", Value::String(error.to_string())),
        ],
    );
}

pub(super) fn ensure_private_dir(path: &Path) -> Result<(), ApiError> {
    crate::storage::fsutil::ensure_private_dir(path).map_err(|error| {
        log_io_error("ensure_private_dir", error);
        ApiError::new(ErrorCode::Internal, "failed to prepare directory")
    })
}

pub(super) fn set_private_file(path: &Path) -> Result<(), ApiError> {
    crate::storage::fsutil::set_file_private(path).map_err(|error| {
        log_io_error("set_private_file", error);
        ApiError::new(ErrorCode::Internal, "failed to secure file")
    })
}

pub(super) fn sync_file(path: &Path) -> Result<(), ApiError> {
    // Windows FlushFileBuffers requires a handle opened with write access.
    OpenOptions::new()
        .write(true)
        .open(path)
        .and_then(|file| file.sync_all())
        .map_err(|error| {
            log_io_error("sync_file", error);
            ApiError::new(ErrorCode::Internal, "failed to sync file")
        })
}

pub(super) fn sync_dir(path: &Path) {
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

pub(super) fn write_bytes_synced(path: &Path, bytes: &[u8]) -> Result<(), ApiError> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|error| {
        log_io_error("write_staging_file", error);
        ApiError::new(ErrorCode::Internal, "failed to write backup file")
    })?;
    file.write_all(bytes).map_err(|error| {
        log_io_error("write_staging_file", error);
        ApiError::new(ErrorCode::Internal, "failed to write backup file")
    })?;
    file.sync_all().map_err(|error| {
        log_io_error("sync_staging_file", error);
        ApiError::new(ErrorCode::Internal, "failed to sync backup file")
    })?;
    drop(file);
    set_private_file(path)?;
    Ok(())
}

pub(super) fn hash_file(path: &Path) -> io::Result<(String, u64)> {
    use sha2::{Digest, Sha256};
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        size += read as u64;
        hasher.update(&buffer[..read]);
    }
    Ok((hex::encode(hasher.finalize()), size))
}

#[derive(Debug)]
pub(super) enum CopyFailure {
    Missing,
    NotRegular,
    SizeMismatch { actual: u64, expected: u64 },
    HashMismatch { actual: String, expected: String },
    Io(io::Error),
}

pub(super) fn copy_file_verified(
    source: &Path,
    destination: &Path,
    expected_size: Option<u64>,
    expected_sha: Option<&str>,
) -> Result<u64, CopyFailure> {
    use sha2::{Digest, Sha256};
    let metadata = match fs::symlink_metadata(source) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(CopyFailure::Missing);
        }
        Err(error) => return Err(CopyFailure::Io(error)),
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(CopyFailure::NotRegular);
    }
    if let Some(expected) = expected_size
        && metadata.len() != expected
    {
        return Err(CopyFailure::SizeMismatch {
            actual: metadata.len(),
            expected,
        });
    }
    if let Some(parent) = destination.parent() {
        ensure_private_dir(parent).map_err(|_| {
            CopyFailure::Io(io::Error::other("failed to create destination directory"))
        })?;
    }
    let mut input = File::open(source).map_err(CopyFailure::Io)?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut output = options.open(destination).map_err(CopyFailure::Io)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut size = 0u64;
    loop {
        let read = input.read(&mut buffer).map_err(CopyFailure::Io)?;
        if read == 0 {
            break;
        }
        size += read as u64;
        hasher.update(&buffer[..read]);
        output.write_all(&buffer[..read]).map_err(CopyFailure::Io)?;
    }
    if let Some(expected) = expected_size
        && size != expected
    {
        return Err(CopyFailure::SizeMismatch {
            actual: size,
            expected,
        });
    }
    if let Some(expected) = expected_sha {
        let actual = hex::encode(hasher.finalize());
        if actual != expected {
            return Err(CopyFailure::HashMismatch {
                actual,
                expected: expected.to_string(),
            });
        }
    }
    output.sync_all().map_err(CopyFailure::Io)?;
    drop(output);
    crate::storage::fsutil::set_file_private(destination).map_err(CopyFailure::Io)?;
    Ok(size)
}

pub(super) fn probe_writable(parent: &Path, field: &str) -> Result<(), ApiError> {
    let probe_path = parent.join(format!(
        ".shiori-write-probe-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let result = (|| -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&probe_path)?;
        file.write_all(b"shiori-backup-probe")?;
        file.sync_all()?;
        drop(file);
        fs::remove_file(&probe_path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&probe_path);
        return Err(invalid(
            field,
            "not_writable",
            "destination parent directory is not writable",
        ));
    }
    Ok(())
}
