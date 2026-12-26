//! Runtime directory preparation and `admin.token` handling.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::process::auth::{ADMIN_TOKEN_BYTES, generate_random_hex};
use crate::process::error::{StartupError, StartupErrorKind};

pub struct Runtime {
    dir: PathBuf,
    admin_token: String,
}

impl Runtime {
    pub fn prepare(dir: &Path) -> Result<Self, StartupError> {
        let dir = std::path::absolute(dir).map_err(|error| {
            StartupError::with_source(
                StartupErrorKind::Runtime,
                format!("failed to resolve runtime directory {}", dir.display()),
                error,
            )
        })?;
        crate::storage::fsutil::ensure_private_dir(&dir)?;
        let admin_token = load_or_create_admin_token(&dir)?;
        Ok(Self { dir, admin_token })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn admin_token(&self) -> &str {
        &self.admin_token
    }
}

pub fn admin_token_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("admin.token")
}

fn load_or_create_admin_token(runtime_dir: &Path) -> Result<String, StartupError> {
    let path = admin_token_path(runtime_dir);
    for _ in 0..3 {
        match fs::metadata(&path) {
            Ok(metadata) => {
                if !metadata.is_file() {
                    return Err(StartupError::new(
                        StartupErrorKind::Permission,
                        format!("{} must be a regular file", path.display()),
                    ));
                }
                crate::storage::fsutil::ensure_file_private_permissions(&path)?;
                return read_admin_token(&path);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let token = generate_random_hex(ADMIN_TOKEN_BYTES).map_err(|error| {
                    StartupError::new(
                        StartupErrorKind::Internal,
                        format!("failed to generate admin token: {error}"),
                    )
                })?;
                let mut options = fs::OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                match options.open(&path) {
                    Ok(mut file) => {
                        let mut contents = token.into_bytes();
                        contents.push(b'\n');
                        file.write_all(&contents).map_err(|error| {
                            StartupError::with_source(
                                StartupErrorKind::Runtime,
                                format!("failed to write {}", path.display()),
                                error,
                            )
                        })?;
                        file.sync_all().map_err(|error| {
                            StartupError::with_source(
                                StartupErrorKind::Runtime,
                                format!("failed to sync {}", path.display()),
                                error,
                            )
                        })?;
                        crate::storage::fsutil::set_file_private(&path).map_err(|error| {
                            StartupError::with_source(
                                StartupErrorKind::Permission,
                                format!("failed to restrict permissions on {}", path.display()),
                                error,
                            )
                        })?;
                        return read_admin_token(&path);
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => {
                        return Err(StartupError::with_source(
                            StartupErrorKind::Runtime,
                            format!("failed to create {}", path.display()),
                            error,
                        ));
                    }
                }
            }
            Err(error) => {
                return Err(StartupError::with_source(
                    StartupErrorKind::Runtime,
                    format!("failed to inspect {}", path.display()),
                    error,
                ));
            }
        }
    }
    Err(StartupError::new(
        StartupErrorKind::Runtime,
        format!("failed to initialize {}", path.display()),
    ))
}

fn read_admin_token(path: &Path) -> Result<String, StartupError> {
    let contents = fs::read_to_string(path).map_err(|error| {
        StartupError::with_source(
            StartupErrorKind::Runtime,
            format!("failed to read {}", path.display()),
            error,
        )
    })?;
    let token = contents.trim_end_matches(['\n', '\r']);
    let valid = token.len() == ADMIN_TOKEN_BYTES * 2
        && token.bytes().all(|byte| byte.is_ascii_hexdigit())
        && !token.contains(char::is_whitespace);
    if !valid {
        return Err(StartupError::new(
            StartupErrorKind::Permission,
            format!(
                "{} does not contain a valid 64-character hex token",
                path.display()
            ),
        ));
    }
    Ok(token.to_string())
}
