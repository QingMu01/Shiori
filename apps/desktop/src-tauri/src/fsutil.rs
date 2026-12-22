//! Small file-system helpers shared by local preferences, MCP config writes and
//! text exports. Writes go through a sibling temporary file so a crash or full
//! disk never leaves a truncated target.

use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

pub(crate) fn write_atomic(path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(
            ErrorKind::InvalidInput,
            "target path has no parent directory",
        )
    })?;
    let file_name = path
        .file_name()
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "target path has no file name"))?;
    let label = file_name.to_string_lossy();
    let mut last_collision = None;
    for _ in 0..64 {
        let sequence = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let temporary = parent.join(format!(".{label}.tmp-{}-{sequence}", std::process::id()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(if private { 0o600 } else { 0o666 });
        }
        let mut file = match options.open(&temporary) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                last_collision = Some(error);
                continue;
            }
            Err(error) => return Err(error),
        };
        let write_result = file.write_all(bytes).and_then(|_| file.sync_all());
        drop(file);
        if let Err(error) = write_result {
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }
        if let Err(error) = fs::rename(&temporary, path) {
            let _ = fs::remove_file(&temporary);
            return Err(error);
        }
        #[cfg(unix)]
        {
            // Persist the directory entry rename as well; failure here does not
            // invalidate the already-written file.
            if let Ok(directory) = fs::File::open(parent) {
                let _ = directory.sync_all();
            }
        }
        #[cfg(not(unix))]
        let _ = private;
        return Ok(());
    }
    Err(last_collision.unwrap_or_else(|| {
        io::Error::new(
            ErrorKind::AlreadyExists,
            "could not create a unique temporary file",
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::test_support::TempDir;

    #[test]
    fn atomic_write_creates_and_overwrites_without_leaving_temp_files() {
        let dir = TempDir::new("atomic-write");
        let target = dir.path().join("settings.json");
        write_atomic(&target, b"first", true).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"first");

        write_atomic(&target, b"second version", true).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"second version");

        let names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["settings.json".to_string()]);
    }

    #[test]
    fn atomic_write_rejects_paths_without_a_file_name() {
        let dir = TempDir::new("atomic-invalid");
        assert!(write_atomic(dir.path(), b"x", false).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn private_atomic_write_uses_owner_only_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new("atomic-private");
        let target = dir.path().join("settings.json");
        write_atomic(&target, b"{}", true).unwrap();
        let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
