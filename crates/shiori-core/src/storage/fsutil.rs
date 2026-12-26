//! File-system helpers that keep the library and runtime directories private.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::process::error::{StartupError, StartupErrorKind};

/// Canonicalizes the longest existing prefix of `path` and appends the
/// remaining lexical components. Used for startup and import-root isolation
/// checks before directories exist.
pub fn canonicalize_lenient(path: &Path) -> io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let mut current = absolute.as_path();
    let mut suffix: Vec<OsString> = Vec::new();
    loop {
        match fs::canonicalize(current) {
            Ok(mut base) => {
                for component in suffix.iter().rev() {
                    base.push(component);
                }
                return Ok(base);
            }
            Err(_) => {
                let Some(name) = current.file_name() else {
                    return Ok(absolute);
                };
                suffix.push(name.to_os_string());
                let Some(parent) = current.parent() else {
                    return Ok(absolute);
                };
                current = parent;
            }
        }
    }
}

/// Returns true when either canonical path equals or contains the other.
pub fn paths_overlap(left: &Path, right: &Path) -> io::Result<bool> {
    let left = canonicalize_lenient(left)?;
    let right = canonicalize_lenient(right)?;
    Ok(left.starts_with(&right) || right.starts_with(&left))
}

/// Reserved prefix used by Core's own staging/internal directories.
/// Compared as ASCII case-insensitively so Windows paths cannot alias it.
pub fn reserved_shiori_prefix(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b".shiori-")
}

fn is_reserved_windows_device_name(segment: &str) -> bool {
    let stem = segment
        .split('.')
        .next()
        .unwrap_or(segment)
        .trim_end_matches([' ', '.']);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// True for a single path segment that is ambiguous or unsafe on Windows
/// (trailing space/dot, separators/control chars, reserved device names,
/// including extension and trailing-space/dot forms).
pub fn portable_segment_invalid(segment: &str) -> bool {
    segment.is_empty()
        || matches!(segment, "." | "..")
        || segment.ends_with(' ')
        || segment.ends_with('.')
        || segment
            .chars()
            .any(|ch| ch == '\\' || ch == ':' || ch == '\0' || (ch as u32) < 0x20 || ch == '\u{7f}')
        || is_reserved_windows_device_name(segment)
}

pub fn ensure_private_dir(path: &Path) -> Result<(), StartupError> {
    match fs::metadata(path) {
        Ok(metadata) => {
            if !metadata.is_dir() {
                return Err(StartupError::with_source(
                    StartupErrorKind::Permission,
                    format!("{} is not a directory", path.display()),
                    io::Error::new(io::ErrorKind::InvalidInput, "not a directory"),
                ));
            }
            set_dir_private(path)?;
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            create_private_dir_all(path)?;
            set_dir_private(path)?;
            Ok(())
        }
        Err(error) => Err(StartupError::with_source(
            StartupErrorKind::Runtime,
            format!("failed to inspect directory {}", path.display()),
            error,
        )),
    }
}

#[cfg(unix)]
fn create_private_dir_all(path: &Path) -> Result<(), StartupError> {
    use std::os::unix::fs::DirBuilderExt;
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true).mode(0o700);
    builder.create(path).map_err(|error| {
        StartupError::with_source(
            StartupErrorKind::Runtime,
            format!("failed to create directory {}", path.display()),
            error,
        )
    })
}

#[cfg(not(unix))]
fn create_private_dir_all(path: &Path) -> Result<(), StartupError> {
    fs::create_dir_all(path).map_err(|error| {
        StartupError::with_source(
            StartupErrorKind::Runtime,
            format!("failed to create directory {}", path.display()),
            error,
        )
    })
}

#[cfg(unix)]
fn set_dir_private(path: &Path) -> Result<(), StartupError> {
    use std::os::unix::fs::PermissionsExt;
    let metadata = fs::metadata(path).map_err(|error| {
        StartupError::with_source(
            StartupErrorKind::Runtime,
            format!("failed to inspect directory {}", path.display()),
            error,
        )
    })?;
    if metadata.permissions().mode() & 0o777 != 0o700 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|error| {
            StartupError::with_source(
                StartupErrorKind::Permission,
                format!("failed to restrict permissions on {}", path.display()),
                error,
            )
        })?;
    }
    Ok(())
}

#[cfg(windows)]
fn set_dir_private(path: &Path) -> Result<(), StartupError> {
    windows_acl::set_private_acl(path, true).map_err(|error| {
        StartupError::with_source(
            StartupErrorKind::Permission,
            format!("failed to restrict Windows ACL on {}", path.display()),
            error,
        )
    })
}

#[cfg(unix)]
pub fn set_file_private(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(windows)]
pub fn set_file_private(path: &Path) -> io::Result<()> {
    windows_acl::set_private_acl(path, false)
}

#[cfg(not(any(unix, windows)))]
pub fn set_file_private(_path: &Path) -> io::Result<()> {
    Ok(())
}

pub fn ensure_file_private_permissions(path: &Path) -> Result<(), StartupError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = fs::metadata(path).map_err(|error| {
            StartupError::with_source(
                StartupErrorKind::Runtime,
                format!("failed to inspect {}", path.display()),
                error,
            )
        })?;
        let mode = metadata.permissions().mode() & 0o777;
        if mode != 0o600 {
            return Err(StartupError::new(
                StartupErrorKind::Permission,
                format!(
                    "{} must have permissions 0600 (found {mode:04o}); refusing to start",
                    path.display()
                ),
            ));
        }
    }
    #[cfg(windows)]
    {
        let private = windows_acl::is_private_acl(path).map_err(|error| {
            StartupError::with_source(
                StartupErrorKind::Runtime,
                format!("failed to inspect Windows ACL on {}", path.display()),
                error,
            )
        })?;
        if !private {
            return Err(StartupError::new(
                StartupErrorKind::Permission,
                format!(
                    "{} must be accessible only to the current user; refusing to start",
                    path.display()
                ),
            ));
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
    }
    Ok(())
}

#[cfg(windows)]
mod windows_acl {
    use std::ffi::OsStr;
    use std::io;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr;

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree, WIN32_ERROR,
    };
    use windows_sys::Win32::Security::Authorization::{
        EXPLICIT_ACCESS_W, GetNamedSecurityInfoW, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, SET_ACCESS,
        SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID, TRUSTEE_IS_USER, TRUSTEE_W,
    };
    use windows_sys::Win32::Security::{
        ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation, DACL_SECURITY_INFORMATION,
        EqualSid, GetAce, GetAclInformation, GetTokenInformation, NO_INHERITANCE,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
        SUB_CONTAINERS_AND_OBJECTS_INHERIT, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows_sys::core::PWSTR;

    struct CurrentUserSid {
        _buffer: Vec<usize>,
        sid: PSID,
    }

    fn last_error() -> io::Error {
        io::Error::last_os_error()
    }

    fn win32_error(code: WIN32_ERROR) -> io::Error {
        io::Error::from_raw_os_error(code as i32)
    }

    fn to_wide(path: &Path) -> Vec<u16> {
        OsStr::new(path.as_os_str())
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn current_user_sid() -> io::Result<CurrentUserSid> {
        let mut token: HANDLE = ptr::null_mut();
        let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
        if opened == 0 {
            return Err(last_error());
        }
        let result = (|| -> io::Result<CurrentUserSid> {
            let mut needed: u32 = 0;
            unsafe {
                GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
            }
            if needed == 0 {
                return Err(last_error());
            }
            let words = (needed as usize).div_ceil(size_of::<usize>());
            let mut buffer = vec![0usize; words.max(1)];
            let filled = unsafe {
                GetTokenInformation(
                    token,
                    TokenUser,
                    buffer.as_mut_ptr().cast(),
                    needed,
                    &mut needed,
                )
            };
            if filled == 0 {
                return Err(last_error());
            }
            let token_user = unsafe { ptr::read_unaligned(buffer.as_ptr().cast::<TOKEN_USER>()) };
            if token_user.User.Sid.is_null() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "token user SID is null",
                ));
            }
            Ok(CurrentUserSid {
                _buffer: buffer,
                sid: token_user.User.Sid,
            })
        })();
        unsafe {
            CloseHandle(token);
        }
        result
    }

    pub(super) fn set_private_acl(path: &Path, is_directory: bool) -> io::Result<()> {
        let user = current_user_sid()?;
        let inheritance = if is_directory {
            SUB_CONTAINERS_AND_OBJECTS_INHERIT
        } else {
            NO_INHERITANCE
        };
        let entry = EXPLICIT_ACCESS_W {
            grfAccessPermissions: FILE_ALL_ACCESS,
            grfAccessMode: SET_ACCESS,
            grfInheritance: inheritance,
            Trustee: TRUSTEE_W {
                pMultipleTrustee: ptr::null_mut(),
                MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_USER,
                ptstrName: user.sid as PWSTR,
            },
        };
        let mut new_acl: *mut ACL = ptr::null_mut();
        let result = unsafe { SetEntriesInAclW(1, &entry, ptr::null(), &mut new_acl) };
        if result != ERROR_SUCCESS {
            return Err(win32_error(result));
        }
        let wide = to_wide(path);
        let info = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
        let result = unsafe {
            SetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                info,
                ptr::null_mut(),
                ptr::null_mut(),
                new_acl,
                ptr::null(),
            )
        };
        unsafe {
            LocalFree(new_acl as HLOCAL);
        }
        if result != ERROR_SUCCESS {
            return Err(win32_error(result));
        }
        Ok(())
    }

    pub(super) fn is_private_acl(path: &Path) -> io::Result<bool> {
        let user = current_user_sid()?;
        let wide = to_wide(path);
        let mut dacl: *mut ACL = ptr::null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
        let result = unsafe {
            GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut dacl,
                ptr::null_mut(),
                &mut descriptor,
            )
        };
        if result != ERROR_SUCCESS {
            return Err(win32_error(result));
        }
        let checked = (|| -> io::Result<bool> {
            if dacl.is_null() {
                return Ok(false);
            }
            let mut info: ACL_SIZE_INFORMATION = unsafe { std::mem::zeroed() };
            let got = unsafe {
                GetAclInformation(
                    dacl as *const ACL,
                    (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
                    size_of::<ACL_SIZE_INFORMATION>() as u32,
                    AclSizeInformation,
                )
            };
            if got == 0 {
                return Err(last_error());
            }
            if info.AceCount == 0 {
                return Ok(false);
            }
            for index in 0..info.AceCount {
                let mut ace: *mut core::ffi::c_void = ptr::null_mut();
                if unsafe { GetAce(dacl as *const ACL, index, &mut ace) } == 0 {
                    return Err(last_error());
                }
                if ace.is_null() {
                    return Ok(false);
                }
                let header = unsafe { ptr::read_unaligned(ace as *const ACE_HEADER) };
                // Only access-allowed ACEs for the current user are allowed.
                if header.AceType != 0 {
                    return Ok(false);
                }
                let ace_sid =
                    unsafe { (ace as *const u8).add(size_of::<ACE_HEADER>() + 4) as PSID };
                if unsafe { EqualSid(ace_sid, user.sid) } == 0 {
                    return Ok(false);
                }
            }
            Ok(true)
        })();
        unsafe {
            LocalFree(descriptor as HLOCAL);
        }
        checked
    }
}

pub fn ensure_private_subdir(parent: &Path, name: &str) -> Result<(), StartupError> {
    ensure_private_dir(&parent.join(name))
}

pub fn write_atomic_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "atomic write path has no parent",
        )
    })?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid file name"))?;
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);
    let temp_path = parent.join(format!(
        ".{file_name}.tmp.{}.{}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp_path)?;
    if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    drop(file);
    if let Err(error) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    set_file_private(path)?;
    Ok(())
}

/// Atomically renames a directory without overwriting an existing target
/// (contract §8.39, §8.42). Returns `AlreadyExists` when `destination` exists.
#[cfg(target_os = "linux")]
pub fn rename_dir_noreplace(source: &Path, destination: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let src = CString::new(source.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    let dst = CString::new(destination.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    // Linux RENAME_NOREPLACE = 1.
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            src.as_ptr(),
            libc::AT_FDCWD,
            dst.as_ptr(),
            1,
        )
    };
    if result == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if matches!(
        error.raw_os_error(),
        Some(libc::EEXIST) | Some(libc::ENOTEMPTY)
    ) {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "destination already exists",
        ));
    }
    // Kernels/filesystems without RENAME_NOREPLACE cannot do an atomic
    // no-replace rename; fall back to the portability path with a pre-check.
    if matches!(
        error.raw_os_error(),
        Some(libc::ENOSYS) | Some(libc::EINVAL) | Some(libc::EOPNOTSUPP)
    ) {
        match fs::symlink_metadata(destination) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "destination already exists",
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        return fs::rename(source, destination);
    }
    Err(error)
}

#[cfg(all(unix, not(target_os = "linux")))]
pub fn rename_dir_noreplace(source: &Path, destination: &Path) -> io::Result<()> {
    match fs::symlink_metadata(destination) {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination already exists",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    fs::rename(source, destination)
}

#[cfg(windows)]
pub fn rename_dir_noreplace(source: &Path, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    if fs::symlink_metadata(destination).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "destination already exists",
        ));
    }
    let source_wide: Vec<u16> = source
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let destination_wide: Vec<u16> = destination
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // Without MOVEFILE_REPLACE_EXISTING MoveFileExW fails if the target exists.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::MoveFileExW(
            source_wide.as_ptr(),
            destination_wide.as_ptr(),
            windows_sys::Win32::Storage::FileSystem::MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok != 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    // ERROR_FILE_EXISTS (80) and ERROR_ALREADY_EXISTS (183) explicitly mean
    // the target exists. ERROR_ACCESS_DENIED (5) can come from permissions or
    // ACLs, so only map it to AlreadyExists when the destination is confirmed.
    let already_exists = matches!(error.raw_os_error(), Some(80) | Some(183));
    if already_exists || fs::symlink_metadata(destination).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "destination already exists",
        ));
    }
    Err(error)
}

#[cfg(not(any(unix, windows)))]
pub fn rename_dir_noreplace(source: &Path, destination: &Path) -> io::Result<()> {
    match fs::symlink_metadata(destination) {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination already exists",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    fs::rename(source, destination)
}

#[cfg(test)]
mod tests {
    use super::{portable_segment_invalid, reserved_shiori_prefix};

    #[test]
    fn portable_segment_rules_cover_windows_aliases() {
        for invalid in [
            "",
            ".",
            "..",
            "CON",
            "con",
            "CON.txt",
            "CON .txt",
            "NUL",
            "prn.log",
            "AUX",
            "COM1",
            "com9.png",
            "LPT1",
            "lpt9.txt",
            "trailing ",
            "trailing.",
            "bad:name",
            "bad\\name",
            "control\u{1f}",
            "delete\u{7f}",
        ] {
            assert!(portable_segment_invalid(invalid), "{invalid:?}");
        }
        for valid in ["normal", "COM10", "LPT0", "console", "con-1", "file.name"] {
            assert!(!portable_segment_invalid(valid), "{valid:?}");
        }
    }

    #[test]
    fn reserved_shiori_prefix_is_ascii_case_insensitive() {
        for prefix in [".shiori-foo", ".SHIORI-foo", ".Shiori-backup"] {
            assert!(reserved_shiori_prefix(prefix), "{prefix:?}");
        }
        for allowed in [".shiori", "shiori-foo", ".shior", "normal"] {
            assert!(!reserved_shiori_prefix(allowed), "{allowed:?}");
        }
    }
}
