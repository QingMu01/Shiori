//! Consistent backup, read-only verification and restore to a new library
//! (contract §8.42–§8.44).
//!
//! A backup is a self-contained directory: a consistent SQLite snapshot,
//! `library.json` and every blob still referenced by a non-purged asset, described
//! by a normalized manifest. The stages live in sibling files: `create`,
//! `inspect` / `inspect_catalog`, `restore` and `validate_*`; `staging` and `io`
//! hold the crash-safe publication primitives they share.

mod create;
mod inspect;
mod inspect_catalog;
mod io;
mod restore;
mod staging;
mod targets;
mod validate_restore;
mod validate_rows;

use serde::{Deserialize, Serialize};
use shiori_api::ApiError;

use crate::storage::canonical_json::canonical_json_bytes;

pub(crate) use self::create::create;
pub(crate) use self::inspect::verify;
pub(crate) use self::restore::restore;

pub(super) const BACKUP_PREFIX: &str = ".shiori-backup-";

pub(super) const RESTORE_PREFIX: &str = ".shiori-restore-";

pub(super) const STAGING_SUFFIX: &str = ".tmp";

pub(super) const STAGING_MARKER_SUFFIX: &str = ".stage";

pub(super) const PENDING_PUBLICATION_SETTING_PREFIX: &str = "backup_pending_publication:";

pub(super) const STALE_ORPHAN_MARKER_AGE_SECONDS: u64 = 86_400;

pub(super) const EXCLUDES: &[&str] = &["backups", "core.lock", "derived", "tmp"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LibraryMeta {
    library_id: String,
    schema_version: u32,
    created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BackupManifestBlob {
    sha256: String,
    size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BackupManifestCounts {
    assets: u64,
    versions: u64,
    file_refs: u64,
    blobs: u64,
    blob_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BackupManifest {
    schema: String,
    backup_id: String,
    created_at: String,
    library_id: String,
    library_schema_version: u32,
    catalog_sha256: String,
    library_meta_sha256: String,
    blobs: Vec<BackupManifestBlob>,
    counts: BackupManifestCounts,
    excludes: Vec<String>,
}

impl BackupManifest {
    fn canonical_bytes(&self) -> Result<Vec<u8>, ApiError> {
        let value = serde_json::to_value(self)
            .map_err(|error| crate::storage::db::internal_error("backup manifest encode", error))?;
        canonical_json_bytes(&value)
    }
}
