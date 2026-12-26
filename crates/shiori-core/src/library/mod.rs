//! Library directory layout, `library.json` and schema negotiation.

pub mod maintenance;
pub mod tenant;

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use shiori_api::AssetClass;
use uuid::Uuid;

use crate::process::error::{StartupError, StartupErrorKind};
use crate::storage::db::{CURRENT_SCHEMA_VERSION, Database};
use crate::storage::time::{compact_utc_stamp, now_rfc3339};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LibraryMeta {
    library_id: String,
    schema_version: u32,
    created_at: String,
}

pub struct Library {
    root: PathBuf,
    library_id: String,
    schema_version: u32,
    created_at: String,
}

impl Library {
    pub fn open_or_init(root: &Path) -> Result<(Self, Database), StartupError> {
        let root = std::path::absolute(root).map_err(|error| {
            StartupError::with_source(
                StartupErrorKind::Runtime,
                format!("failed to resolve library path {}", root.display()),
                error,
            )
        })?;
        let meta_path = root.join("library.json");
        let db_path = root.join("catalog.db");
        let meta_exists = meta_path.exists();
        let db_exists = db_path.exists();

        if !meta_exists && db_exists {
            return Err(StartupError::new(
                StartupErrorKind::IncompatibleLibrary,
                format!(
                    "library {} is incomplete: catalog.db exists without library.json",
                    root.display()
                ),
            ));
        }

        if meta_exists {
            let mut meta = read_meta(&meta_path)?;
            if meta.schema_version > CURRENT_SCHEMA_VERSION {
                return Err(StartupError::new(
                    StartupErrorKind::IncompatibleLibrary,
                    format!(
                        "library schema version {} is newer than supported version {CURRENT_SCHEMA_VERSION}; upgrade Shiori Core",
                        meta.schema_version
                    ),
                ));
            }
            if meta.schema_version < 1 {
                return Err(StartupError::new(
                    StartupErrorKind::IncompatibleLibrary,
                    format!(
                        "library schema version {} is not supported (expected {CURRENT_SCHEMA_VERSION})",
                        meta.schema_version
                    ),
                ));
            }
            if Uuid::parse_str(&meta.library_id).is_err() {
                return Err(StartupError::new(
                    StartupErrorKind::IncompatibleLibrary,
                    "library.json contains an invalid library_id",
                ));
            }
            if !db_exists {
                return Err(StartupError::new(
                    StartupErrorKind::IncompatibleLibrary,
                    format!("library {} is missing catalog.db", root.display()),
                ));
            }
            if meta.schema_version < CURRENT_SCHEMA_VERSION {
                backup_before_migration(
                    &root,
                    meta.schema_version,
                    CURRENT_SCHEMA_VERSION,
                    &db_path,
                    &meta_path,
                )?;
            }
            crate::storage::fsutil::ensure_private_dir(&root)?;
            for sub in ["blobs", "derived", "tmp"] {
                crate::storage::fsutil::ensure_private_subdir(&root, sub)?;
            }
            let database = Database::open(&db_path)?;
            let schema_version = {
                let mut conn = database.lock();
                crate::storage::db::migrate(&mut conn)?
            };
            if schema_version != CURRENT_SCHEMA_VERSION {
                return Err(StartupError::new(
                    StartupErrorKind::IncompatibleLibrary,
                    format!(
                        "library schema version {schema_version} is not supported (expected {CURRENT_SCHEMA_VERSION})"
                    ),
                ));
            }
            if meta.schema_version < schema_version {
                meta.schema_version = schema_version;
                write_meta(&meta_path, &meta)?;
            }
            Ok((
                Self {
                    root,
                    library_id: meta.library_id,
                    schema_version,
                    created_at: meta.created_at,
                },
                database,
            ))
        } else {
            crate::storage::fsutil::ensure_private_dir(&root)?;
            for sub in ["blobs", "derived", "tmp"] {
                crate::storage::fsutil::ensure_private_subdir(&root, sub)?;
            }
            let database = Database::open(&db_path)?;
            let schema_version = {
                let mut conn = database.lock();
                crate::storage::db::migrate(&mut conn)?
            };
            let meta = LibraryMeta {
                library_id: Uuid::new_v4().to_string(),
                schema_version,
                created_at: now_rfc3339(),
            };
            write_meta(&meta_path, &meta)?;
            Ok((
                Self {
                    root,
                    library_id: meta.library_id,
                    schema_version,
                    created_at: meta.created_at,
                },
                database,
            ))
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn library_id(&self) -> &str {
        &self.library_id
    }

    pub fn schema_version(&self) -> u32 {
        self.schema_version
    }

    #[allow(dead_code)]
    pub fn created_at(&self) -> &str {
        &self.created_at
    }

    #[allow(dead_code)]
    pub fn supported_asset_classes(&self) -> Vec<AssetClass> {
        vec![
            AssetClass::StaticImage,
            AssetClass::FrameSequence,
            AssetClass::Document,
            AssetClass::TimedMedia,
            AssetClass::Model,
            AssetClass::Bundle,
            AssetClass::Opaque,
        ]
    }
}

fn backup_before_migration(
    root: &Path,
    from_version: u32,
    to_version: u32,
    db_path: &Path,
    meta_path: &Path,
) -> Result<PathBuf, StartupError> {
    let backups_root = root.join("backups");
    crate::storage::fsutil::ensure_private_dir(&backups_root)?;
    let stamp = compact_utc_stamp();
    let mut name = format!("migration-v{from_version}-to-v{to_version}-{stamp}");
    let mut backup_dir = backups_root.join(&name);
    let mut suffix = 1u32;
    while backup_dir.exists() {
        suffix += 1;
        name = format!("migration-v{from_version}-to-v{to_version}-{stamp}-{suffix}");
        backup_dir = backups_root.join(&name);
    }
    crate::storage::fsutil::ensure_private_dir(&backup_dir)?;
    let result = (|| -> Result<(), StartupError> {
        copy_private_synced(db_path, &backup_dir.join("catalog.db"))?;
        let wal_name = format!(
            "{}-wal",
            db_path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("catalog.db")
        );
        let wal_path = db_path.with_file_name(&wal_name);
        if wal_path.exists() {
            copy_private_synced(&wal_path, &backup_dir.join(&wal_name))?;
        }
        copy_private_synced(meta_path, &backup_dir.join("library.json"))?;
        sync_dir(&backup_dir);
        sync_dir(&backups_root);
        Ok(())
    })();
    if let Err(error) = result {
        let _ = fs::remove_dir_all(&backup_dir);
        return Err(error);
    }
    Ok(backup_dir)
}

fn copy_private_synced(source: &Path, destination: &Path) -> Result<(), StartupError> {
    fs::copy(source, destination).map_err(|error| {
        StartupError::with_source(
            StartupErrorKind::Runtime,
            format!(
                "failed to back up {} to {}",
                source.display(),
                destination.display()
            ),
            error,
        )
    })?;
    // Windows FlushFileBuffers requires a handle opened with write access.
    fs::OpenOptions::new()
        .write(true)
        .open(destination)
        .and_then(|file| file.sync_all())
        .map_err(|error| {
            StartupError::with_source(
                StartupErrorKind::Runtime,
                format!("failed to sync backup file {}", destination.display()),
                error,
            )
        })?;
    crate::storage::fsutil::set_file_private(destination).map_err(|error| {
        StartupError::with_source(
            StartupErrorKind::Permission,
            format!(
                "failed to restrict backup file permissions on {}",
                destination.display()
            ),
            error,
        )
    })?;
    Ok(())
}

fn sync_dir(path: &Path) {
    #[cfg(unix)]
    {
        if let Ok(dir) = fs::File::open(path) {
            let _ = dir.sync_all();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn read_meta(path: &Path) -> Result<LibraryMeta, StartupError> {
    let bytes = fs::read(path).map_err(|error| {
        StartupError::with_source(
            StartupErrorKind::Runtime,
            format!("failed to read library.json at {}", path.display()),
            error,
        )
    })?;
    let meta: LibraryMeta = serde_json::from_slice(&bytes).map_err(|error| {
        StartupError::new(
            StartupErrorKind::IncompatibleLibrary,
            format!("library.json is not valid: {error}"),
        )
    })?;
    Ok(meta)
}

fn write_meta(path: &Path, meta: &LibraryMeta) -> Result<(), StartupError> {
    let bytes = serde_json::to_vec_pretty(meta).map_err(|error| {
        StartupError::new(
            StartupErrorKind::Internal,
            format!("failed to encode library.json: {error}"),
        )
    })?;
    let mut bytes = bytes;
    bytes.push(b'\n');
    crate::storage::fsutil::write_atomic_private(path, &bytes).map_err(|error| {
        StartupError::with_source(
            StartupErrorKind::Runtime,
            format!("failed to write library.json at {}", path.display()),
            error,
        )
    })
}
