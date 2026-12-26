//! Single-instance advisory lock on `<library>/core.lock`.
//!
//! The lock is acquired before the library is opened, migrated or written.
//! The operating system releases it automatically when the process exits or
//! crashes.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use crate::process::error::{StartupError, StartupErrorKind};

pub struct LibraryLock {
    _file: File,
    path: PathBuf,
}

impl LibraryLock {
    pub fn acquire(library_dir: &Path) -> Result<Self, StartupError> {
        let path = library_dir.join("core.lock");
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(&path).map_err(|error| {
            StartupError::with_source(
                StartupErrorKind::Runtime,
                format!("failed to open library lock {}", path.display()),
                error,
            )
        })?;
        acquire_exclusive(&file).map_err(|error| {
            if error.kind() == io::ErrorKind::WouldBlock {
                StartupError::with_source(
                    StartupErrorKind::AlreadyRunning,
                    format!(
                        "another Core instance is already using library {}",
                        library_dir.display()
                    ),
                    error,
                )
            } else {
                StartupError::with_source(
                    StartupErrorKind::Runtime,
                    format!("failed to acquire library lock {}", path.display()),
                    error,
                )
            }
        })?;
        let _ = crate::storage::fsutil::set_file_private(&path);
        Ok(Self { _file: file, path })
    }

    #[allow(dead_code)]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Attempts to acquire a non-blocking exclusive advisory lock on an already
/// open file. Returns `Ok(false)` when another handle holds the lock.
#[cfg(unix)]
pub(crate) fn try_lock_exclusive(file: &File) -> io::Result<bool> {
    use std::os::unix::io::AsRawFd;
    let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if result == 0 {
        Ok(true)
    } else {
        let error = io::Error::last_os_error();
        let code = error.raw_os_error();
        if code == Some(libc::EWOULDBLOCK) || code == Some(libc::EAGAIN) {
            Ok(false)
        } else {
            Err(error)
        }
    }
}

#[cfg(windows)]
pub(crate) fn try_lock_exclusive(file: &File) -> io::Result<bool> {
    use std::mem::zeroed;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
    use windows_sys::Win32::Storage::FileSystem::{
        LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    let mut overlapped: OVERLAPPED = unsafe { zeroed() };
    let ok = unsafe {
        LockFileEx(
            file.as_raw_handle(),
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut overlapped,
        )
    };
    if ok != 0 {
        Ok(true)
    } else {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
            Ok(false)
        } else {
            Err(error)
        }
    }
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn try_lock_exclusive(_file: &File) -> io::Result<bool> {
    Ok(true)
}

#[cfg(unix)]
fn acquire_exclusive(file: &File) -> io::Result<()> {
    if try_lock_exclusive(file)? {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "lock is already held",
        ))
    }
}

#[cfg(windows)]
fn acquire_exclusive(file: &File) -> io::Result<()> {
    if try_lock_exclusive(file)? {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "lock is already held",
        ))
    }
}

#[cfg(not(any(unix, windows)))]
fn acquire_exclusive(_file: &File) -> io::Result<()> {
    Ok(())
}
