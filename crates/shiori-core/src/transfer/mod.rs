//! Cross-library transfer receipts and self-contained asset packages
//! (`admin.transfer.*`; design §16, contract §8.65).
//!
//! Export reads authoritative rows, verifies Blob bytes outside the catalog
//! lock, and publishes a self-contained package directory atomically.
//! Import verifies the whole package before staging Blobs and commits all
//! authoritative rows in a single transaction. Finalize changes source
//! lifecycle only after the target has already accepted the package.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use shiori_api::{
    ActorRef, ApiError, AssetClass, AssetDerivationView, ErrorCode, IDEMPOTENCY_RETENTION_SECONDS,
    LifecycleInfo, LifecycleState, MetadataView, Placement, RelationKind, RelationRef, RightsField,
    RightsFieldChange, RightsFieldValue, RightsSource, SequenceView, TechnicalFacts,
    TransferAssetInfo, TransferBlocker, TransferExportParams, TransferExportResult,
    TransferFinalizeParams, TransferFinalizeResult, TransferImportParams, TransferImportResult,
    TransferPlacementCheck, TransferPreflightParams, TransferPreflightResult, TransferReceiptView,
    TransferStatusParams, TransferStatusResult, VersionOrigin,
};

use crate::assets::{self, AssetRow};
use crate::auth::sha256_hex;
use crate::blob;
use crate::canonical_json::canonical_json_bytes;
use crate::db;
use crate::dispatch::AuthContext;
use crate::fsutil;
use crate::params;
use crate::placement;
use crate::state::CoreState;
use crate::store;
use crate::time::{now_epoch, now_rfc3339};

pub const TRANSFER_PACKAGE_SCHEMA_VERSION: u32 = 1;
const MAX_TRANSFER_ID_CHARS: usize = 128;
const MAX_ID_CHARS: usize = 256;
const MAX_PACKAGE_DIR_CHARS: usize = 2048;
const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;
const MAX_RELATIVE_PATH_CHARS: usize = 1024;

// ---------------------------------------------------------------------------
// Package format
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackageFileRef {
    role: shiori_api::FileRole,
    ordinal: u32,
    position: u32,
    name: String,
    mime: String,
    blob_sha256: String,
    size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    technical_facts: Option<TechnicalFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relative_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackageVersion {
    version_id: String,
    version_number: u32,
    origin: VersionOrigin,
    created_at: String,
    created_by: ActorRef,
    technical_facts: TechnicalFacts,
    frame_map: shiori_api::FrameMapView,
    sequences: Vec<SequenceView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    default_sequence: Option<String>,
    summary: shiori_api::FrameStructureSummary,
    file_refs: Vec<PackageFileRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackageCollection {
    collection_id: String,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    revision: u64,
    created_at: String,
    updated_at: String,
    created_by: ActorRef,
    added_at: String,
    added_by: ActorRef,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackageRightsHistory {
    revision: u64,
    at: String,
    source: RightsSource,
    #[serde(default)]
    changes: Vec<RightsFieldChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    batch_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackageRights {
    revision: u64,
    updated_at: String,
    updated_by: ActorRef,
    fields: BTreeMap<String, RightsFieldValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    valid_from_epoch: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    valid_until_epoch: Option<i64>,
    history: Vec<PackageRightsHistory>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackageAsset {
    placement: Placement,
    lifecycle: LifecycleState,
    created_at: String,
    updated_at: String,
    created_by: ActorRef,
    metadata: MetadataView,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    derivation: Option<AssetDerivationView>,
    relations: Vec<RelationRef>,
    collections: Vec<PackageCollection>,
    rights: PackageRights,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TransferManifest {
    schema_version: u32,
    transfer_id: String,
    source_library_id: String,
    target_library_id: String,
    asset_id: String,
    asset_class: AssetClass,
    exported_at: String,
    source_version_id: String,
    metadata_revision: u64,
    package_digest: String,
    asset: PackageAsset,
    versions: Vec<PackageVersion>,
}

// ---------------------------------------------------------------------------
// Error helpers
// ---------------------------------------------------------------------------

fn invalid(field: &str, reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn conflict(reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::Conflict, message).with_detail("reason", reason)
}

fn not_found(reason: &str, message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorCode::NotFound, message).with_detail("reason", reason)
}

fn log_io(context: &'static str, error: impl std::fmt::Display) {
    crate::log::error(
        "transfer_io_error",
        &[
            ("context", Value::String(context.to_string())),
            ("detail", Value::String(error.to_string())),
        ],
    );
}

fn validate_transfer_id(raw: &str, field: &str) -> Result<String, ApiError> {
    let valid = !raw.is_empty()
        && raw.chars().count() <= MAX_TRANSFER_ID_CHARS
        && raw
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | ':' | '-'));
    if !valid {
        return Err(invalid(
            field,
            "invalid_transfer_id",
            "transfer_id must be 1-128 characters of A-Za-z0-9._:-",
        ));
    }
    Ok(raw.to_string())
}

fn validate_id(raw: &str, field: &str) -> Result<String, ApiError> {
    if raw.is_empty() || raw.chars().count() > MAX_ID_CHARS || raw.chars().any(char::is_control) {
        return Err(invalid(
            field,
            "invalid_value",
            format!("{field} must be a non-empty identifier"),
        ));
    }
    Ok(raw.to_string())
}

fn is_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

// ---------------------------------------------------------------------------
// Receipt storage
// ---------------------------------------------------------------------------

struct ReceiptRow {
    transfer_id: String,
    direction: String,
    peer_library_id: String,
    asset_id: String,
    source_version_id: Option<String>,
    metadata_revision: Option<u64>,
    package_digest: Option<String>,
    state: String,
    detail_json: String,
    created_at: String,
    updated_at: String,
}

impl ReceiptRow {
    fn detail_value(&self) -> Value {
        serde_json::from_str(&self.detail_json).unwrap_or_else(|_| json!({}))
    }

    fn view(&self) -> TransferReceiptView {
        TransferReceiptView {
            transfer_id: self.transfer_id.clone(),
            direction: self.direction.clone(),
            peer_library_id: self.peer_library_id.clone(),
            asset_id: self.asset_id.clone(),
            source_version_id: self.source_version_id.clone(),
            metadata_revision: self.metadata_revision,
            package_digest: self.package_digest.clone(),
            state: self.state.clone(),
            detail: self.detail_value(),
            created_at: self.created_at.clone(),
            updated_at: self.updated_at.clone(),
        }
    }
}

const RECEIPT_COLUMNS: &str = "transfer_id, direction, peer_library_id, asset_id, \
source_version_id, metadata_revision, package_digest, state, detail_json, created_at, updated_at";

fn receipt_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ReceiptRow> {
    Ok(ReceiptRow {
        transfer_id: row.get(0)?,
        direction: row.get(1)?,
        peer_library_id: row.get(2)?,
        asset_id: row.get(3)?,
        source_version_id: row.get(4)?,
        metadata_revision: row
            .get::<_, Option<i64>>(5)?
            .map(|value| value.max(0) as u64),
        package_digest: row.get(6)?,
        state: row.get(7)?,
        detail_json: row.get(8)?,
        created_at: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

fn load_receipt(
    conn: &Connection,
    transfer_id: &str,
    direction: &str,
) -> Result<Option<ReceiptRow>, ApiError> {
    let sql = format!(
        "SELECT {RECEIPT_COLUMNS} FROM transfer_receipts
         WHERE transfer_id = ?1 AND direction = ?2"
    );
    db::map_db(
        "transfer receipt lookup",
        conn.query_row(&sql, params![transfer_id, direction], receipt_from_row)
            .optional(),
    )
}

fn latest_receipt_for_asset(
    conn: &Connection,
    asset_id: &str,
    direction: &str,
) -> Result<Option<ReceiptRow>, ApiError> {
    let sql = format!(
        "SELECT {RECEIPT_COLUMNS} FROM transfer_receipts
         WHERE asset_id = ?1 AND direction = ?2
         ORDER BY updated_at DESC, transfer_id DESC LIMIT 1"
    );
    db::map_db(
        "transfer receipt asset lookup",
        conn.query_row(&sql, params![asset_id, direction], receipt_from_row)
            .optional(),
    )
}

#[allow(clippy::too_many_arguments)]
fn insert_receipt(
    conn: &Connection,
    transfer_id: &str,
    direction: &str,
    peer_library_id: &str,
    asset_id: &str,
    source_version_id: Option<&str>,
    metadata_revision: Option<u64>,
    package_digest: Option<&str>,
    state: &str,
    detail: &Value,
    now_text: &str,
) -> Result<(), ApiError> {
    let detail_json = serde_json::to_string(detail)
        .map_err(|error| db::internal_error("transfer detail encode", error))?;
    db::map_db(
        "transfer receipt insert",
        conn.execute(
            "INSERT INTO transfer_receipts(
                transfer_id, direction, peer_library_id, asset_id, source_version_id,
                metadata_revision, package_digest, state, detail_json, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
            params![
                transfer_id,
                direction,
                peer_library_id,
                asset_id,
                source_version_id,
                metadata_revision.map(|value| value as i64),
                package_digest,
                state,
                detail_json,
                now_text,
            ],
        ),
    )
    .map(|_| ())
}

fn update_receipt_state(
    conn: &Connection,
    transfer_id: &str,
    direction: &str,
    state: &str,
    detail: &Value,
    now_text: &str,
) -> Result<(), ApiError> {
    let detail_json = serde_json::to_string(detail)
        .map_err(|error| db::internal_error("transfer detail encode", error))?;
    db::map_db(
        "transfer receipt update",
        conn.execute(
            "UPDATE transfer_receipts
             SET state = ?1, detail_json = ?2, updated_at = ?3
             WHERE transfer_id = ?4 AND direction = ?5",
            params![state, detail_json, now_text, transfer_id, direction],
        ),
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Asset snapshot helpers
// ---------------------------------------------------------------------------

fn asset_file_stats(conn: &Connection, version_id: Option<&str>) -> Result<(u64, u64), ApiError> {
    let Some(version_id) = version_id else {
        return Ok((0, 0));
    };
    let row: Option<(i64, i64)> = db::map_db(
        "transfer file stats",
        conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(size_bytes), 0) FROM version_file_refs
             WHERE version_id = ?1",
            params![version_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional(),
    )?;
    let (count, total) = row.unwrap_or((0, 0));
    Ok((count.max(0) as u64, total.max(0) as u64))
}

fn asset_info(conn: &Connection, asset: &AssetRow) -> Result<TransferAssetInfo, ApiError> {
    let (file_count, total_size_bytes) =
        asset_file_stats(conn, asset.current_version_id.as_deref())?;
    Ok(TransferAssetInfo {
        asset_id: asset.asset_id.clone(),
        asset_class: asset.asset_class,
        lifecycle: asset.lifecycle,
        current_version_id: asset.current_version_id.clone(),
        metadata_revision: asset.metadata_revision,
        placement: Placement {
            path: asset.placement_path.clone(),
        },
        file_count,
        total_size_bytes,
        created_at: asset.created_at.clone(),
        updated_at: asset.updated_at.clone(),
    })
}

// ---------------------------------------------------------------------------
// admin.transfer.preflight
// ---------------------------------------------------------------------------

pub(crate) fn preflight(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    match preflight_inner(state, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn preflight_inner(state: &CoreState, values: &Value) -> Result<Value, ApiError> {
    params::check_known_keys(
        values,
        &["asset_id", "target_library_id", "target_placement"],
        "transfer preflight params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    let asset_id = params::require_string(
        object.get("asset_id").ok_or_else(|| {
            params::invalid_params("missing field `asset_id`")
                .with_detail("field", "asset_id")
                .with_detail("reason", "missing_field")
        })?,
        "asset_id",
        false,
    )?
    .to_string();
    let asset_id = validate_id(&asset_id, "asset_id")?;
    let target_library_id = match object.get("target_library_id") {
        None => None,
        Some(value) => {
            let text = params::require_string(value, "target_library_id", false)?;
            Some(validate_id(text, "target_library_id")?)
        }
    };
    let target_placement = match object.get("target_placement") {
        None => None,
        Some(raw) => Some(placement::parse_placement_value(raw)?),
    };
    let _: TransferPreflightParams = params::deserialize(values)?;

    let conn = state.db.lock();
    let asset = assets::load_asset(&conn, &asset_id)?;
    let mut blockers: Vec<TransferBlocker> = Vec::new();
    let mut current_version_exists = false;
    let mut asset_info_value: Option<TransferAssetInfo> = None;
    if let Some(row) = &asset {
        if row.lifecycle == LifecycleState::Active && row.current_version_id.is_some() {
            let current = row.current_version_id.as_deref().unwrap_or_default();
            if assets::load_version(&conn, current)?.is_some() {
                current_version_exists = true;
            } else if row.lifecycle == LifecycleState::Active {
                blockers.push(TransferBlocker {
                    code: "asset_missing_current_version".to_string(),
                    message: "asset current version is missing".to_string(),
                    details: Some(json!({ "current_version_id": current })),
                });
            }
        } else if row.lifecycle == LifecycleState::Active && row.current_version_id.is_none() {
            blockers.push(TransferBlocker {
                code: "asset_missing_current_version".to_string(),
                message: "asset has no current version".to_string(),
                details: None,
            });
        }
        if row.lifecycle != LifecycleState::Active {
            blockers.push(TransferBlocker {
                code: "asset_not_active".to_string(),
                message: "asset lifecycle is not active".to_string(),
                details: Some(json!({ "lifecycle": row.lifecycle })),
            });
        }
        asset_info_value = Some(asset_info(&conn, row)?);
    }
    let asset_exists = asset.is_some();
    if !asset_exists {
        blockers.push(TransferBlocker {
            code: "asset_not_found".to_string(),
            message: "asset does not exist in this library".to_string(),
            details: Some(json!({ "asset_id": asset_id })),
        });
    }
    let can_export = asset_exists
        && asset
            .as_ref()
            .is_some_and(|row| row.lifecycle == LifecycleState::Active)
        && current_version_exists;

    let effective_placement_path = target_placement
        .as_ref()
        .map(|placement| placement.path.clone())
        .or_else(|| asset.as_ref().map(|row| row.placement_path.clone()))
        .unwrap_or_else(|| placement::ROOT_PLACEMENT.to_string());
    placement::validate_placement_path(&effective_placement_path, "target_placement.path")?;
    let owner = placement::find_active_placement_owner(
        &conn,
        &effective_placement_path,
        asset.as_ref().map(|row| row.asset_id.as_str()),
    )?;
    let placement_available = owner.is_none();
    let placement_check = TransferPlacementCheck {
        path: effective_placement_path.clone(),
        available: placement_available,
        current_asset_id: owner.clone(),
    };

    let mut import_blockers = Vec::new();
    if asset_exists {
        import_blockers.push(TransferBlocker {
            code: "asset_id_exists".to_string(),
            message: "asset_id already exists in this library".to_string(),
            details: Some(json!({ "asset_id": asset_id })),
        });
    }
    if !placement_available {
        import_blockers.push(TransferBlocker {
            code: "placement_conflict".to_string(),
            message: "placement is already occupied by an active asset".to_string(),
            details: Some(json!({
                "placement": { "path": effective_placement_path },
                "current_asset_id": owner,
            })),
        });
    }
    let can_import = !asset_exists && placement_available;

    let existing_export_receipt = latest_receipt_for_asset(&conn, &asset_id, "export")?;
    let existing_import_receipt = latest_receipt_for_asset(&conn, &asset_id, "import")?;

    // Source-oriented callers (target_library_id supplied) see export
    // blockers; target-oriented callers see import blockers.
    let relevant_blockers = if target_library_id.is_some() {
        let mut selected = blockers.clone();
        if target_placement.is_some() && !placement_available {
            selected.push(TransferBlocker {
                code: "placement_conflict".to_string(),
                message: "target placement is already occupied by an active asset".to_string(),
                details: Some(json!({
                    "placement": { "path": effective_placement_path },
                    "current_asset_id": owner,
                })),
            });
        }
        selected
    } else {
        import_blockers
    };

    let result = TransferPreflightResult {
        library_id: state.library_id().to_string(),
        asset_id,
        target_library_id,
        asset_exists,
        asset: asset_info_value,
        can_export,
        can_import,
        transferable: can_export,
        blockers: relevant_blockers,
        placement: placement_check,
        existing_export_receipt: existing_export_receipt.as_ref().map(ReceiptRow::view),
        existing_import_receipt: existing_import_receipt.as_ref().map(ReceiptRow::view),
    };
    serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
}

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

fn validate_package_dir_path(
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
                if fsutil::portable_segment_invalid(text) || fsutil::reserved_shiori_prefix(text) {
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
    if fsutil::portable_segment_invalid(file_name) || fsutil::reserved_shiori_prefix(file_name) {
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

fn validate_package_relative_path(path: &str) -> Result<(), ApiError> {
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
            || fsutil::portable_segment_invalid(segment)
            || fsutil::reserved_shiori_prefix(segment)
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

// ---------------------------------------------------------------------------
// Export snapshot and package publication
// ---------------------------------------------------------------------------

struct ExportSnapshot {
    manifest: TransferManifest,
    blob_sizes: BTreeMap<String, u64>,
}

fn load_metadata_view_for_export(
    conn: &Connection,
    asset: &AssetRow,
) -> Result<MetadataView, ApiError> {
    let field_sources = crate::metadata_commands::load_field_sources(conn, &asset.asset_id)?;
    let history = assets::load_history(conn, &asset.asset_id)?;
    Ok(MetadataView {
        revision: asset.metadata_revision,
        fields: asset.metadata.clone(),
        field_sources,
        history,
    })
}

fn load_package_rights(conn: &Connection, asset_id: &str) -> Result<PackageRights, ApiError> {
    let row = db::map_db(
        "transfer rights lookup",
        conn.query_row(
            "SELECT source_credential_known, source_credential,
                    license_scope_known, license_scope,
                    valid_from_known, valid_from, valid_from_epoch,
                    valid_until_known, valid_until, valid_until_epoch,
                    responsible_party_known, responsible_party,
                    review_status_known, review_status,
                    note_known, note, revision, updated_at, updated_by_json
             FROM asset_rights WHERE asset_id = ?1",
            params![asset_id],
            |row| {
                let known = |index: usize| -> rusqlite::Result<bool> {
                    row.get::<_, i64>(index).map(|value| value != 0)
                };
                Ok((
                    known(0)?,
                    row.get::<_, Option<String>>(1)?,
                    known(2)?,
                    row.get::<_, Option<String>>(3)?,
                    known(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, Option<i64>>(6)?,
                    known(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, Option<i64>>(9)?,
                    known(10)?,
                    row.get::<_, Option<String>>(11)?,
                    known(12)?,
                    row.get::<_, Option<String>>(13)?,
                    known(14)?,
                    row.get::<_, Option<String>>(15)?,
                    row.get::<_, i64>(16)?,
                    row.get::<_, String>(17)?,
                    row.get::<_, String>(18)?,
                ))
            },
        )
        .optional(),
    )?;
    let Some((
        sc_known,
        sc_value,
        ls_known,
        ls_value,
        vf_known,
        vf_value,
        vf_epoch,
        vu_known,
        vu_value,
        vu_epoch,
        rp_known,
        rp_value,
        rs_known,
        rs_value,
        note_known,
        note_value,
        revision,
        updated_at,
        updated_by_json,
    )) = row
    else {
        return Err(db::internal_error(
            "transfer rights lookup",
            "asset is missing rights row",
        ));
    };
    let mut fields = BTreeMap::new();
    fields.insert(
        "source_credential".to_string(),
        RightsFieldValue {
            known: sc_known,
            value: sc_value,
        },
    );
    fields.insert(
        "license_scope".to_string(),
        RightsFieldValue {
            known: ls_known,
            value: ls_value,
        },
    );
    fields.insert(
        "valid_from".to_string(),
        RightsFieldValue {
            known: vf_known,
            value: vf_value,
        },
    );
    fields.insert(
        "valid_until".to_string(),
        RightsFieldValue {
            known: vu_known,
            value: vu_value,
        },
    );
    fields.insert(
        "responsible_party".to_string(),
        RightsFieldValue {
            known: rp_known,
            value: rp_value,
        },
    );
    fields.insert(
        "review_status".to_string(),
        RightsFieldValue {
            known: rs_known,
            value: if rs_known {
                rs_value.or_else(|| Some("unknown".to_string()))
            } else {
                None
            },
        },
    );
    fields.insert(
        "note".to_string(),
        RightsFieldValue {
            known: note_known,
            value: note_value,
        },
    );
    let updated_by: ActorRef = serde_json::from_str(&updated_by_json)
        .map_err(|error| db::internal_error("transfer rights updated_by decode", error))?;
    let history_rows: Vec<PackageRightsHistory> = {
        let mut statement = db::map_db(
            "transfer rights history prepare",
            conn.prepare(
                "SELECT revision, at, source_json, changes_json, batch_id
                 FROM asset_rights_history WHERE asset_id = ?1 ORDER BY revision ASC",
            ),
        )?;
        let rows = statement
            .query_map(params![asset_id], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        let mut out = Vec::new();
        for (revision, at, source_json, changes_json, batch_id) in
            db::map_db("transfer rights history query", rows)?
        {
            let source: RightsSource = serde_json::from_str(&source_json)
                .map_err(|error| db::internal_error("transfer rights source decode", error))?;
            let changes: Vec<RightsFieldChange> = serde_json::from_str(&changes_json)
                .map_err(|error| db::internal_error("transfer rights changes decode", error))?;
            out.push(PackageRightsHistory {
                revision: revision.max(0) as u64,
                at,
                source,
                changes,
                batch_id,
            });
        }
        out
    };
    Ok(PackageRights {
        revision: revision.max(0) as u64,
        updated_at,
        updated_by,
        fields,
        valid_from_epoch: vf_epoch,
        valid_until_epoch: vu_epoch,
        history: history_rows,
    })
}

fn load_package_collections(
    conn: &Connection,
    asset_id: &str,
) -> Result<Vec<PackageCollection>, ApiError> {
    let mut statement = db::map_db(
        "transfer collections prepare",
        conn.prepare(
            "SELECT c.collection_id, c.name, c.description, c.revision,
                    c.created_at, c.updated_at, c.created_by_json,
                    m.added_at, m.added_by_json
             FROM collection_members m
             JOIN collections c ON c.collection_id = m.collection_id
             WHERE m.asset_id = ?1
             ORDER BY c.name ASC, c.collection_id ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![asset_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let mut out = Vec::new();
    for (
        collection_id,
        name,
        description,
        revision,
        created_at,
        updated_at,
        created_by_json,
        added_at,
        added_by_json,
    ) in db::map_db("transfer collections query", rows)?
    {
        let created_by: ActorRef = serde_json::from_str(&created_by_json)
            .map_err(|error| db::internal_error("transfer collection created_by decode", error))?;
        let added_by: ActorRef = serde_json::from_str(&added_by_json)
            .map_err(|error| db::internal_error("transfer collection added_by decode", error))?;
        out.push(PackageCollection {
            collection_id,
            name,
            description,
            revision: revision.max(1) as u64,
            created_at,
            updated_at,
            created_by,
            added_at,
            added_by,
        });
    }
    Ok(out)
}

fn load_package_versions(
    conn: &Connection,
    asset_id: &str,
) -> Result<Vec<PackageVersion>, ApiError> {
    let version_ids: Vec<String> = {
        let mut statement = db::map_db(
            "transfer versions prepare",
            conn.prepare(
                "SELECT version_id FROM asset_versions
                 WHERE asset_id = ?1 ORDER BY version_number ASC, version_id ASC",
            ),
        )?;
        let rows = statement
            .query_map(params![asset_id], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        db::map_db("transfer versions query", rows)?
    };
    let mut out = Vec::with_capacity(version_ids.len());
    for version_id in version_ids {
        let Some(version) = assets::load_version(conn, &version_id)? else {
            return Err(db::internal_error(
                "transfer version lookup",
                "version row disappeared",
            ));
        };
        let mut position_statement = db::map_db(
            "transfer version positions prepare",
            conn.prepare(
                "SELECT position FROM version_file_refs
                 WHERE version_id = ?1 ORDER BY position ASC",
            ),
        )?;
        let positions = position_statement
            .query_map(params![version_id], |row| row.get::<_, i64>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        let positions = db::map_db("transfer version positions query", positions)?;
        let file_refs = version
            .file_refs
            .iter()
            .enumerate()
            .map(|(index, file_ref)| PackageFileRef {
                role: file_ref.role,
                ordinal: file_ref.ordinal,
                // Preserve stored positions, including intentionally sparse
                // positions created by an earlier import, rather than
                // renumbering on every export.
                position: positions
                    .get(index)
                    .map(|value| (*value).max(0) as u32)
                    .unwrap_or(index as u32),
                name: file_ref.name.clone(),
                mime: file_ref.mime.clone(),
                blob_sha256: file_ref.blob_sha256.clone(),
                size_bytes: file_ref.size_bytes,
                technical_facts: file_ref.technical_facts.clone(),
                relative_path: file_ref.relative_path.clone(),
            })
            .collect();
        out.push(PackageVersion {
            version_id: version.version_id,
            version_number: version.version_number,
            origin: version.origin,
            created_at: version.created_at,
            created_by: version.created_by,
            technical_facts: version.technical_facts,
            frame_map: version.frame_map,
            sequences: version.sequences,
            default_sequence: version.default_sequence,
            summary: version.summary,
            file_refs,
        });
    }
    Ok(out)
}

fn build_export_snapshot(
    conn: &Connection,
    state: &CoreState,
    transfer_id: &str,
    asset_id: &str,
    target_library_id: &str,
    exported_at: &str,
) -> Result<ExportSnapshot, ApiError> {
    let Some(asset) = assets::load_asset(conn, asset_id)? else {
        return Err(not_found("asset_not_found", "resource not found"));
    };
    if asset.lifecycle != LifecycleState::Active {
        return Err(
            conflict("asset_not_active", "only active assets can be exported")
                .with_detail("lifecycle", json!(asset.lifecycle)),
        );
    }
    let Some(current_version_id) = asset.current_version_id.clone() else {
        return Err(conflict(
            "asset_missing_current_version",
            "asset has no current version",
        ));
    };
    let versions = load_package_versions(conn, asset_id)?;
    if !versions
        .iter()
        .any(|version| version.version_id == current_version_id)
    {
        return Err(conflict(
            "asset_missing_current_version",
            "asset current version is missing",
        ));
    }
    let created_by_json: String = db::map_db(
        "transfer asset created_by",
        conn.query_row(
            "SELECT created_by_json FROM assets WHERE asset_id = ?1",
            params![asset_id],
            |row| row.get(0),
        ),
    )?;
    let created_by: ActorRef = serde_json::from_str(&created_by_json)
        .map_err(|error| db::internal_error("transfer asset created_by decode", error))?;
    let metadata = load_metadata_view_for_export(conn, &asset)?;
    let derivation = assets::load_asset_derivation(conn, asset_id)?;
    let relations = assets::load_relations(conn, asset_id)?;
    let collections = load_package_collections(conn, asset_id)?;
    let rights = load_package_rights(conn, asset_id)?;

    let mut blob_sizes: BTreeMap<String, u64> = BTreeMap::new();
    for version in &versions {
        for file_ref in &version.file_refs {
            if let Some(existing) = blob_sizes.get(&file_ref.blob_sha256) {
                if *existing != file_ref.size_bytes {
                    return Err(db::internal_error(
                        "transfer blob size conflict",
                        "same blob referenced with different sizes",
                    ));
                }
            } else {
                blob_sizes.insert(file_ref.blob_sha256.clone(), file_ref.size_bytes);
            }
        }
    }

    let manifest = TransferManifest {
        schema_version: TRANSFER_PACKAGE_SCHEMA_VERSION,
        transfer_id: transfer_id.to_string(),
        source_library_id: state.library_id().to_string(),
        target_library_id: target_library_id.to_string(),
        asset_id: asset_id.to_string(),
        asset_class: asset.asset_class,
        exported_at: exported_at.to_string(),
        source_version_id: current_version_id,
        metadata_revision: asset.metadata_revision,
        package_digest: String::new(),
        asset: PackageAsset {
            placement: Placement {
                path: asset.placement_path.clone(),
            },
            lifecycle: asset.lifecycle,
            created_at: asset.created_at.clone(),
            updated_at: asset.updated_at.clone(),
            created_by,
            metadata,
            derivation,
            relations,
            collections,
            rights,
        },
        versions,
    };
    Ok(ExportSnapshot {
        manifest,
        blob_sizes,
    })
}

fn manifest_digest(
    manifest: &TransferManifest,
    blob_sizes: &BTreeMap<String, u64>,
) -> Result<String, ApiError> {
    let mut value = serde_json::to_value(manifest)
        .map_err(|error| db::internal_error("transfer manifest encode", error))?;
    if let Some(object) = value.as_object_mut() {
        object.remove("package_digest");
    }
    let mut material = canonical_json_bytes(&value)?;
    material.extend_from_slice(b"\nblobs\n");
    for (sha, size) in blob_sizes {
        material.extend_from_slice(format!("{sha}:{size}\n").as_bytes());
    }
    Ok(sha256_hex(material))
}

fn verify_blob_file(path: &Path, expected_sha: &str, expected_size: u64) -> Result<(), ApiError> {
    let meta = fs::symlink_metadata(path).map_err(|_| {
        invalid(
            "blobs",
            "blob_missing",
            format!("package blob {expected_sha} is missing"),
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(invalid(
            "blobs",
            "blob_not_regular_file",
            format!("package blob {expected_sha} is not a regular file"),
        ));
    }
    if meta.len() != expected_size {
        return Err(invalid(
            "blobs",
            "blob_size_mismatch",
            format!("package blob {expected_sha} size does not match manifest"),
        ));
    }
    let mut file = File::open(path).map_err(|error| {
        log_io("open source blob", &error);
        ApiError::new(ErrorCode::Internal, "failed to read blob")
    })?;
    let (sha, size) = hash_reader(&mut file)?;
    if sha != expected_sha || size != expected_size {
        return Err(invalid(
            "blobs",
            "blob_digest_mismatch",
            format!("package blob {expected_sha} does not match its content hash"),
        ));
    }
    Ok(())
}

fn hash_reader(reader: &mut impl Read) -> Result<(String, u64), ApiError> {
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    let mut size = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|error| db::internal_error("hash reader", error))?;
        if read == 0 {
            break;
        }
        size += read as u64;
        hasher.update(&buffer[..read]);
    }
    Ok((hex::encode(hasher.finalize()), size))
}

fn verify_source_blobs(state: &CoreState, snapshot: &ExportSnapshot) -> Result<(), ApiError> {
    for (sha, size) in &snapshot.blob_sizes {
        let path = blob::blob_path(state.library.root(), sha);
        let meta = fs::symlink_metadata(&path).map_err(|_| {
            ApiError::new(ErrorCode::Internal, "source blob is missing")
                .with_detail("reason", "source_blob_missing")
                .with_detail("blob_sha256", sha.as_str())
        })?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(
                ApiError::new(ErrorCode::Internal, "source blob is not a regular file")
                    .with_detail("reason", "source_blob_invalid")
                    .with_detail("blob_sha256", sha.as_str()),
            );
        }
        let mut file = File::open(&path).map_err(|error| {
            log_io("open source blob", &error);
            ApiError::new(ErrorCode::Internal, "failed to read source blob")
        })?;
        let (actual_sha, actual_size) = hash_reader(&mut file)?;
        if actual_sha != *sha || actual_size != *size {
            return Err(
                ApiError::new(ErrorCode::Internal, "source blob failed verification")
                    .with_detail("reason", "source_blob_corrupt")
                    .with_detail("blob_sha256", sha.as_str()),
            );
        }
    }
    Ok(())
}

struct TempDirGuard {
    path: PathBuf,
    armed: bool,
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

/// Removes a package directory published by the current export call unless
/// the call commits its receipt successfully. Reused pre-existing packages
/// never create this guard.
struct PackageCleanupGuard {
    path: PathBuf,
    armed: bool,
}

impl PackageCleanupGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PackageCleanupGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

fn write_synced(path: &Path, bytes: &[u8]) -> Result<(), ApiError> {
    let mut file = File::create(path).map_err(|error| {
        log_io("create transfer package file", &error);
        ApiError::new(ErrorCode::Internal, "failed to write transfer package")
    })?;
    file.write_all(bytes).map_err(|error| {
        log_io("write transfer package file", &error);
        ApiError::new(ErrorCode::Internal, "failed to write transfer package")
    })?;
    file.sync_all().map_err(|error| {
        log_io("sync transfer package file", &error);
        ApiError::new(ErrorCode::Internal, "failed to write transfer package")
    })?;
    Ok(())
}

fn copy_file_verified(
    source: &Path,
    dest: &Path,
    expected_sha: &str,
    expected_size: u64,
) -> Result<(), ApiError> {
    use sha2::Digest;
    let mut reader = File::open(source).map_err(|error| {
        log_io("open source blob for copy", &error);
        ApiError::new(ErrorCode::Internal, "failed to read source blob")
    })?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut writer = options.open(dest).map_err(|error| {
        log_io("create package blob", &error);
        ApiError::new(ErrorCode::Internal, "failed to write transfer package")
    })?;
    let mut hasher = sha2::Sha256::new();
    let mut size = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|error| db::internal_error("read source blob", error))?;
        if read == 0 {
            break;
        }
        size += read as u64;
        hasher.update(&buffer[..read]);
        writer
            .write_all(&buffer[..read])
            .map_err(|error| db::internal_error("write package blob", error))?;
    }
    writer
        .sync_all()
        .map_err(|error| db::internal_error("sync package blob", error))?;
    let sha = hex::encode(hasher.finalize());
    if sha != expected_sha || size != expected_size {
        return Err(
            ApiError::new(ErrorCode::Internal, "source blob failed verification")
                .with_detail("reason", "source_blob_corrupt")
                .with_detail("blob_sha256", expected_sha),
        );
    }
    Ok(())
}

fn publish_package(
    state: &CoreState,
    target: &Path,
    manifest: &TransferManifest,
    blob_sizes: &BTreeMap<String, u64>,
) -> Result<(), ApiError> {
    let parent = target.parent().ok_or_else(|| {
        invalid(
            "package_dir",
            "invalid_package_dir",
            "package_dir has no parent directory",
        )
    })?;
    let temp_name = format!(".shiori-transfer-{}.tmp", uuid::Uuid::new_v4());
    let temp_path = parent.join(temp_name);
    fs::create_dir(&temp_path).map_err(|error| {
        log_io("create transfer staging dir", &error);
        ApiError::new(ErrorCode::Internal, "failed to stage transfer package")
    })?;
    let mut guard = TempDirGuard {
        path: temp_path.clone(),
        armed: true,
    };
    let blobs_dir = temp_path.join("blobs");
    fs::create_dir(&blobs_dir).map_err(|error| {
        log_io("create transfer blobs dir", &error);
        ApiError::new(ErrorCode::Internal, "failed to stage transfer package")
    })?;
    for (sha, size) in blob_sizes {
        let source = blob::blob_path(state.library.root(), sha);
        let dest = blobs_dir.join(sha);
        copy_file_verified(&source, &dest, sha, *size)?;
    }
    let manifest_json = serde_json::to_vec_pretty(manifest)
        .map_err(|error| db::internal_error("transfer manifest encode", error))?;
    write_synced(&temp_path.join("transfer.json"), &manifest_json)?;
    match fs::symlink_metadata(target) {
        Ok(_) => {
            return Err(conflict("package_dir_exists", "package_dir already exists"));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            log_io("inspect package target", &error);
            return Err(ApiError::new(
                ErrorCode::Internal,
                "failed to inspect package_dir",
            ));
        }
    }
    fs::rename(&temp_path, target).map_err(|error| {
        log_io("publish transfer package", &error);
        ApiError::new(ErrorCode::Internal, "failed to publish transfer package")
    })?;
    guard.armed = false;
    #[cfg(unix)]
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Reads and fully verifies an existing package directory. Returns the
/// manifest and blob map when valid; path/symlink/digest problems are
/// reported as `invalid_request` with stable reasons.
fn read_verified_package(
    package_dir: &Path,
) -> Result<(TransferManifest, BTreeMap<String, u64>), ApiError> {
    let root_meta = fs::symlink_metadata(package_dir).map_err(|_| {
        invalid(
            "package_dir",
            "package_not_found",
            "package_dir does not exist",
        )
    })?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(invalid(
            "package_dir",
            "not_directory",
            "package_dir must be a real directory",
        ));
    }
    let manifest_path = package_dir.join("transfer.json");
    let manifest_meta = fs::symlink_metadata(&manifest_path).map_err(|_| {
        invalid(
            "package_dir",
            "manifest_missing",
            "package transfer.json is missing",
        )
    })?;
    if manifest_meta.file_type().is_symlink() || !manifest_meta.is_file() {
        return Err(invalid(
            "package_dir",
            "manifest_invalid",
            "package transfer.json must be a regular file",
        ));
    }
    if manifest_meta.len() > MAX_MANIFEST_BYTES {
        return Err(invalid(
            "package_dir",
            "manifest_too_large",
            "package transfer.json exceeds the size limit",
        ));
    }
    let bytes = fs::read(&manifest_path).map_err(|error| {
        log_io("read transfer manifest", &error);
        invalid(
            "package_dir",
            "manifest_unreadable",
            "package transfer.json is not readable",
        )
    })?;
    let manifest: TransferManifest = serde_json::from_slice(&bytes).map_err(|error| {
        invalid(
            "package_dir",
            "manifest_invalid",
            format!("package transfer.json is invalid: {error}"),
        )
    })?;
    if manifest.schema_version != TRANSFER_PACKAGE_SCHEMA_VERSION {
        return Err(invalid(
            "package_dir",
            "unsupported_package_schema",
            format!(
                "unsupported transfer package schema version {}",
                manifest.schema_version
            ),
        ));
    }
    validate_manifest(&manifest)?;

    let mut blob_sizes: BTreeMap<String, u64> = BTreeMap::new();
    for version in &manifest.versions {
        for file_ref in &version.file_refs {
            if let Some(existing) = blob_sizes.get(&file_ref.blob_sha256) {
                if *existing != file_ref.size_bytes {
                    return Err(invalid(
                        "package_dir",
                        "manifest_invalid",
                        "same blob is referenced with different sizes",
                    ));
                }
            } else {
                blob_sizes.insert(file_ref.blob_sha256.clone(), file_ref.size_bytes);
            }
        }
    }
    let expected_digest = manifest_digest(&manifest, &blob_sizes)?;
    if !is_digest(&manifest.package_digest) || expected_digest != manifest.package_digest {
        return Err(invalid(
            "package_dir",
            "package_digest_mismatch",
            "package_digest does not match the package contents",
        ));
    }
    let blobs_dir = package_dir.join("blobs");
    let blobs_meta = fs::symlink_metadata(&blobs_dir).map_err(|_| {
        invalid(
            "package_dir",
            "blobs_missing",
            "package blobs directory is missing",
        )
    })?;
    if blobs_meta.file_type().is_symlink() || !blobs_meta.is_dir() {
        return Err(invalid(
            "package_dir",
            "blobs_invalid",
            "package blobs must be a real directory",
        ));
    }
    let mut found: BTreeSet<String> = BTreeSet::new();
    let entries = fs::read_dir(&blobs_dir).map_err(|error| {
        log_io("read package blobs dir", &error);
        invalid(
            "package_dir",
            "blobs_unreadable",
            "package blobs directory is not readable",
        )
    })?;
    for entry in entries {
        let entry = entry.map_err(|error| {
            log_io("read package blob entry", &error);
            invalid(
                "package_dir",
                "blobs_unreadable",
                "package blobs directory is not readable",
            )
        })?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let meta = entry.metadata().map_err(|error| {
            log_io("inspect package blob", &error);
            invalid(
                "package_dir",
                "blobs_invalid",
                "package blob could not be inspected",
            )
        })?;
        if meta.file_type().is_symlink() || !meta.is_file() || !is_digest(&name) {
            return Err(invalid(
                "package_dir",
                "blobs_invalid",
                "package blobs directory contains an unexpected entry",
            ));
        }
        if !found.insert(name) {
            return Err(invalid(
                "package_dir",
                "blobs_invalid",
                "duplicate package blob entry",
            ));
        }
    }
    if found != blob_sizes.keys().cloned().collect::<BTreeSet<_>>() {
        return Err(invalid(
            "package_dir",
            "blobs_mismatch",
            "package blobs do not match referenced blobs",
        ));
    }
    for (sha, size) in &blob_sizes {
        verify_blob_file(&blobs_dir.join(sha), sha, *size)?;
    }
    Ok((manifest, blob_sizes))
}

fn validate_manifest(manifest: &TransferManifest) -> Result<(), ApiError> {
    let bad = |message: &str| invalid("package_dir", "manifest_invalid", message.to_string());
    validate_transfer_id(&manifest.transfer_id, "package_dir")
        .map_err(|_| bad("manifest transfer_id is invalid"))?;
    validate_id(&manifest.source_library_id, "package_dir")
        .map_err(|_| bad("manifest source_library_id is invalid"))?;
    validate_id(&manifest.target_library_id, "package_dir")
        .map_err(|_| bad("manifest target_library_id is invalid"))?;
    validate_id(&manifest.asset_id, "package_dir")
        .map_err(|_| bad("manifest asset_id is invalid"))?;
    if manifest.metadata_revision < 1 {
        return Err(bad("manifest metadata_revision is invalid"));
    }
    if manifest.asset.lifecycle != LifecycleState::Active {
        return Err(bad("manifest asset lifecycle must be active"));
    }
    if manifest.asset.metadata.revision != manifest.metadata_revision {
        return Err(bad("manifest metadata revision mismatch"));
    }
    if manifest.versions.is_empty() {
        return Err(bad("manifest has no versions"));
    }
    placement::validate_placement_path(&manifest.asset.placement.path, "placement.path")
        .map_err(|_| bad("manifest placement is invalid"))?;
    if manifest.asset.created_at.is_empty() || manifest.asset.updated_at.is_empty() {
        return Err(bad("manifest asset timestamps are empty"));
    }
    if manifest.exported_at.is_empty() {
        return Err(bad("manifest exported_at is empty"));
    }
    let mut version_ids = BTreeSet::new();
    let mut version_numbers = BTreeSet::new();
    for version in &manifest.versions {
        if version.version_id.is_empty() || version.version_number < 1 {
            return Err(bad("manifest version identity is invalid"));
        }
        if !version_ids.insert(version.version_id.clone())
            || !version_numbers.insert(version.version_number)
        {
            return Err(bad("manifest has duplicate version identity"));
        }
        if version.created_at.is_empty() {
            return Err(bad("manifest version created_at is empty"));
        }
        validate_version_package(version)
            .map_err(|_| bad("manifest version structure is invalid"))?;
    }
    if !version_ids.contains(&manifest.source_version_id) {
        return Err(bad("manifest source_version_id is not in versions"));
    }
    let metadata = &manifest.asset.metadata;
    if metadata.revision < 1 {
        return Err(bad("manifest metadata revision is invalid"));
    }
    if metadata.history.is_empty() {
        return Err(bad("manifest metadata history is empty"));
    }
    let mut history_revision = 0u64;
    for entry in &metadata.history {
        if entry.revision < 1 || entry.revision <= history_revision {
            return Err(bad("manifest metadata history revisions are not ascending"));
        }
        history_revision = entry.revision;
    }
    if history_revision != metadata.revision {
        return Err(bad(
            "manifest metadata history does not reach metadata_revision",
        ));
    }
    let allowed_sources = [
        "title",
        "summary",
        "description",
        "category",
        "series",
        "applicable_scenes",
        "avoid_scenes",
        "notes",
        "tags",
        "relations",
        "collections",
    ];
    for field in metadata.field_sources.keys() {
        if !allowed_sources.contains(&field.as_str()) {
            return Err(bad("manifest metadata field source is invalid"));
        }
    }
    let mut relation_keys = BTreeSet::new();
    for relation in &manifest.asset.relations {
        if relation.kind == RelationKind::Unknown || relation.asset_id.is_empty() {
            return Err(bad("manifest relation is invalid"));
        }
        if !relation_keys.insert((relation.kind.as_str(), relation.asset_id.clone())) {
            return Err(bad("manifest has duplicate relation"));
        }
    }
    let mut collection_names = BTreeSet::new();
    for collection in &manifest.asset.collections {
        if collection.name.is_empty()
            || collection.name.chars().count() > 256
            || !collection_names.insert(collection.name.clone())
        {
            return Err(bad("manifest collection is invalid"));
        }
        if collection.created_at.is_empty() || collection.updated_at.is_empty() {
            return Err(bad("manifest collection timestamps are empty"));
        }
    }
    validate_package_rights(&manifest.asset.rights)
        .map_err(|_| bad("manifest rights are invalid"))?;
    Ok(())
}

fn validate_version_package(version: &PackageVersion) -> Result<(), ApiError> {
    let bad = |reason: &str| invalid("package_dir", reason, "invalid version package");
    if version.file_refs.is_empty() {
        return Err(bad("manifest_invalid"));
    }
    let mut roles = BTreeSet::new();
    let mut positions = BTreeSet::new();
    let mut has_primary = false;
    for file_ref in &version.file_refs {
        if file_ref.name.is_empty()
            || file_ref.mime.is_empty()
            || !is_digest(&file_ref.blob_sha256)
            || !positions.insert(file_ref.position)
            || !roles.insert((assets::role_as_str(file_ref.role), file_ref.ordinal))
        {
            return Err(bad("manifest_invalid"));
        }
        if let Some(path) = &file_ref.relative_path {
            validate_package_relative_path(path)?;
        }
        if file_ref.role == shiori_api::FileRole::Primary {
            has_primary = true;
        }
    }
    if !has_primary {
        return Err(bad("manifest_invalid"));
    }
    let frame_keys: BTreeSet<&str> = version
        .frame_map
        .frames
        .iter()
        .map(|frame| frame.key.as_str())
        .collect();
    if frame_keys.len() != version.frame_map.frames.len() {
        return Err(bad("manifest_invalid"));
    }
    for frame in &version.frame_map.frames {
        if frame.key.is_empty()
            || !roles.contains(&(
                assets::role_as_str(frame.source_file),
                frame.source_file_ordinal,
            ))
        {
            return Err(bad("manifest_invalid"));
        }
        if frame.rect.width == 0 || frame.rect.height == 0 {
            return Err(bad("manifest_invalid"));
        }
    }
    let mut sequence_names = BTreeSet::new();
    for sequence in &version.sequences {
        if sequence.name.is_empty() || !sequence_names.insert(sequence.name.clone()) {
            return Err(bad("manifest_invalid"));
        }
        for frame_key in &sequence.frames {
            if !frame_keys.contains(frame_key.as_str()) {
                return Err(bad("manifest_invalid"));
            }
        }
    }
    if let Some(default_sequence) = &version.default_sequence
        && !sequence_names.contains(default_sequence)
    {
        return Err(bad("manifest_invalid"));
    }
    Ok(())
}

fn validate_package_rights(rights: &PackageRights) -> Result<(), ApiError> {
    let bad = || invalid("package_dir", "manifest_invalid", "invalid package rights");
    if rights.revision < 1 || rights.updated_at.is_empty() {
        return Err(bad());
    }
    if rights.fields.len() != RightsField::ALL.len() {
        return Err(bad());
    }
    for field in RightsField::ALL {
        if !rights.fields.contains_key(field.as_str()) {
            return Err(bad());
        }
    }
    let mut revision = 0u64;
    for entry in &rights.history {
        if entry.revision < 1 || entry.revision <= revision || entry.at.is_empty() {
            return Err(bad());
        }
        revision = entry.revision;
    }
    if rights.history.is_empty() || revision != rights.revision {
        return Err(bad());
    }
    Ok(())
}

fn strip_volatile_manifest_fields(value: &mut Value) {
    if let Some(object) = value.as_object_mut() {
        object.remove("exported_at");
        object.remove("package_digest");
    }
}

fn collect_value_differences(prefix: &str, left: &Value, right: &Value, out: &mut Vec<String>) {
    match (left, right) {
        (Value::Object(left_map), Value::Object(right_map)) => {
            let mut keys: BTreeSet<&String> = left_map.keys().collect();
            keys.extend(right_map.keys());
            for key in keys {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                match (left_map.get(key), right_map.get(key)) {
                    (Some(left_value), Some(right_value)) => {
                        collect_value_differences(&path, left_value, right_value, out);
                    }
                    _ => out.push(path),
                }
            }
        }
        (Value::Array(left_items), Value::Array(right_items)) => {
            if left_items.len() != right_items.len() {
                out.push(if prefix.is_empty() {
                    "manifest".to_string()
                } else {
                    prefix.to_string()
                });
            } else {
                for (index, (left_value, right_value)) in
                    left_items.iter().zip(right_items.iter()).enumerate()
                {
                    let item_prefix = if prefix.is_empty() {
                        index.to_string()
                    } else {
                        format!("{prefix}[{index}]")
                    };
                    collect_value_differences(&item_prefix, left_value, right_value, out);
                }
            }
        }
        _ => {
            if left != right {
                out.push(if prefix.is_empty() {
                    "manifest".to_string()
                } else {
                    prefix.to_string()
                });
            }
        }
    }
}

/// Complete source-contract comparison for an existing package manifest.
/// Volatile fields (`exported_at`, `package_digest`) are excluded so an
/// unchanged source can reuse its package idempotently, while any placement,
/// rights, metadata or version change is reported as a stable diff path.
fn manifest_source_changes(
    expected: &TransferManifest,
    current: &TransferManifest,
) -> Result<Vec<String>, ApiError> {
    let mut expected_value = serde_json::to_value(expected)
        .map_err(|error| db::internal_error("transfer manifest encode", error))?;
    let mut current_value = serde_json::to_value(current)
        .map_err(|error| db::internal_error("transfer manifest encode", error))?;
    strip_volatile_manifest_fields(&mut expected_value);
    strip_volatile_manifest_fields(&mut current_value);
    let mut changes = Vec::new();
    collect_value_differences("", &expected_value, &current_value, &mut changes);
    Ok(changes)
}

// ---------------------------------------------------------------------------
// admin.transfer.export
// ---------------------------------------------------------------------------

pub(crate) fn export(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match export_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn export_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.transfer.export";
    params::check_known_keys(
        values,
        &[
            "transfer_id",
            "asset_id",
            "target_library_id",
            "package_dir",
        ],
        "transfer export params",
    )?;
    let parsed: TransferExportParams = params::deserialize(values)?;
    let transfer_id = validate_transfer_id(&parsed.transfer_id, "transfer_id")?;
    let asset_id = validate_id(&parsed.asset_id, "asset_id")?;
    let target_library_id = validate_id(&parsed.target_library_id, "target_library_id")?;
    if target_library_id == state.library_id() {
        return Err(conflict(
            "same_library",
            "source and target library must be different",
        ));
    }
    let source_library_id = state.library_id().to_string();
    let (package_path, existed) = validate_package_dir_path(state, &parsed.package_dir, false)?;
    let package_dir_text = package_path.to_string_lossy().into_owned();

    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);

    // An existing export receipt is the strongest idempotency signal.
    let existing_receipt = {
        let conn = state.db.lock();
        load_receipt(&conn, &transfer_id, "export")?
    };
    if let Some(receipt) = existing_receipt {
        return replay_export(
            state,
            &receipt,
            &transfer_id,
            &asset_id,
            &target_library_id,
            &package_path,
            &package_dir_text,
        );
    }

    // Reuse or reject a pre-existing package directory. Every verification
    // failure on an existing directory is a stable package_dir_conflict.
    let mut cleanup_guard: Option<PackageCleanupGuard> = None;
    let mut reused_manifest: Option<(TransferManifest, BTreeMap<String, u64>)> = None;
    if existed {
        let (manifest, blobs) = read_verified_package(&package_path).map_err(|error| {
            let existing_reason = error
                .details
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("manifest_invalid")
                .to_string();
            conflict(
                "package_dir_conflict",
                "existing package_dir is not a valid verified package",
            )
            .with_detail("existing_reason", existing_reason)
            .with_detail("existing_message", error.message.clone())
            .with_detail(
                "existing_details",
                Value::Object(error.details.into_iter().collect()),
            )
        })?;
        if manifest.transfer_id != transfer_id
            || manifest.asset_id != asset_id
            || manifest.source_library_id != source_library_id
            || manifest.target_library_id != target_library_id
        {
            return Err(conflict(
                "package_dir_conflict",
                "existing package_dir belongs to a different transfer",
            )
            .with_detail("existing_transfer_id", manifest.transfer_id.clone()));
        }
        reused_manifest = Some((manifest, blobs));
    }

    // Snapshot authoritative rows while holding the lock only briefly.
    let snapshot = {
        let conn = state.db.lock();
        build_export_snapshot(
            &conn,
            state,
            &transfer_id,
            &asset_id,
            &target_library_id,
            &now_text,
        )?
    };
    let mut snapshot = snapshot;
    if let Some((existing_manifest, existing_blobs)) = &reused_manifest {
        let mut changes = manifest_source_changes(existing_manifest, &snapshot.manifest)?;
        if existing_blobs != &snapshot.blob_sizes {
            changes.push("blobs".to_string());
        }
        if !changes.is_empty() {
            return Err(conflict(
                "source_changed",
                "source asset changed after the existing package was written",
            )
            .with_detail("changes", json!(changes))
            .with_detail(
                "expected",
                json!({
                    "source_version_id": existing_manifest.source_version_id,
                    "metadata_revision": existing_manifest.metadata_revision,
                }),
            )
            .with_detail(
                "current",
                json!({
                    "source_version_id": snapshot.manifest.source_version_id,
                    "metadata_revision": snapshot.manifest.metadata_revision,
                }),
            ));
        }
        snapshot.manifest.package_digest = existing_manifest.package_digest.clone();
        snapshot.manifest.exported_at = existing_manifest.exported_at.clone();
    } else {
        // Verify source blobs and produce the package outside the lock.
        verify_source_blobs(state, &snapshot)?;
        let digest = manifest_digest(&snapshot.manifest, &snapshot.blob_sizes)?;
        snapshot.manifest.package_digest = digest;
        publish_package(
            state,
            &package_path,
            &snapshot.manifest,
            &snapshot.blob_sizes,
        )?;
        cleanup_guard = Some(PackageCleanupGuard::new(package_path.clone()));
    }

    let version_ids: Vec<String> = snapshot
        .manifest
        .versions
        .iter()
        .map(|version| version.version_id.clone())
        .collect();
    let file_count: u64 = snapshot
        .manifest
        .versions
        .iter()
        .map(|version| version.file_refs.len() as u64)
        .sum();
    let total_size_bytes: u64 = snapshot.blob_sizes.values().copied().sum();
    let result = TransferExportResult {
        transfer_id: transfer_id.clone(),
        asset_id: asset_id.clone(),
        source_library_id: source_library_id.clone(),
        target_library_id: target_library_id.clone(),
        package_dir: package_dir_text.clone(),
        package_digest: snapshot.manifest.package_digest.clone(),
        source_version_id: snapshot.manifest.source_version_id.clone(),
        metadata_revision: snapshot.manifest.metadata_revision,
        version_ids: version_ids.clone(),
        file_count,
        total_size_bytes,
        state: "exported".to_string(),
        already_exported: reused_manifest.is_some(),
    };
    let detail = json!({
        "package_dir": package_dir_text,
        "exported_at": snapshot.manifest.exported_at,
        "version_ids": version_ids,
        "file_count": file_count,
        "total_size_bytes": total_size_bytes,
    });

    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
        drop(conn);
        // This call created the package but an idempotency replay owns the
        // result; drop our unreferenced package copy.
        drop(cleanup_guard.take());
        return Ok(replayed);
    }
    if let Some(existing) = load_receipt(&tx, &transfer_id, "export")? {
        db::map_db("transaction commit", tx.commit())?;
        drop(conn);
        // Another caller won the race with its own receipt/package dir; clean
        // up only the package directory this call published.
        drop(cleanup_guard.take());
        return replay_export_value(
            state,
            &existing,
            &transfer_id,
            &asset_id,
            &target_library_id,
            &package_path,
            &package_dir_text,
        );
    }
    let current = assets::load_asset(&tx, &asset_id)?
        .ok_or_else(|| not_found("asset_not_found", "resource not found"))?;
    if current.lifecycle != LifecycleState::Active
        || current.current_version_id.as_deref()
            != Some(snapshot.manifest.source_version_id.as_str())
        || current.metadata_revision != snapshot.manifest.metadata_revision
    {
        return Err(
            conflict("source_changed", "source asset changed while exporting")
                .with_detail(
                    "expected",
                    json!({
                        "source_version_id": snapshot.manifest.source_version_id,
                        "metadata_revision": snapshot.manifest.metadata_revision,
                    }),
                )
                .with_detail(
                    "current",
                    json!({
                        "current_version_id": current.current_version_id,
                        "metadata_revision": current.metadata_revision,
                        "lifecycle": current.lifecycle,
                    }),
                ),
        );
    }
    insert_receipt(
        &tx,
        &transfer_id,
        "export",
        &target_library_id,
        &asset_id,
        Some(&snapshot.manifest.source_version_id),
        Some(snapshot.manifest.metadata_revision),
        Some(&snapshot.manifest.package_digest),
        "exported",
        &detail,
        &now_text,
    )?;
    let value = serde_json::to_value(&result)
        .map_err(|error| db::internal_error("result encode", error))?;
    let resource = format!("asset:{asset_id}");
    store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some(&resource),
            "ok",
            None,
            json!({
                "transfer_id": transfer_id,
                "asset_id": asset_id,
                "source_library_id": source_library_id,
                "target_library_id": target_library_id,
                "package_dir": package_dir_text,
                "package_digest": snapshot.manifest.package_digest,
                "source_version_id": snapshot.manifest.source_version_id,
                "metadata_revision": snapshot.manifest.metadata_revision,
                "version_ids": version_ids,
                "file_count": file_count,
                "total_size_bytes": total_size_bytes,
                "already_exported": false,
            }),
        ),
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    store::insert_event(
        &tx,
        "transfer.exported",
        &now_text,
        &json!({
            "transfer_id": transfer_id,
            "asset_id": asset_id,
            "source_library_id": source_library_id,
            "target_library_id": target_library_id,
            "package_digest": snapshot.manifest.package_digest,
            "source_version_id": snapshot.manifest.source_version_id,
            "metadata_revision": snapshot.manifest.metadata_revision,
            "actor": auth.event_actor(),
        }),
    )
    .map_err(|error| db::internal_error("event insert", error))?;
    if let Some(key) = idempotency_key {
        store::record_idempotency(
            &tx,
            &principal,
            METHOD,
            key,
            &hash,
            &value,
            &now_text,
            now + IDEMPOTENCY_RETENTION_SECONDS as i64,
        )?;
    }
    crate::fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    if let Some(mut guard) = cleanup_guard.take() {
        guard.disarm();
    }
    crate::fault::trigger("response.after_commit_before_send");
    Ok(value)
}

fn replay_export(
    state: &CoreState,
    receipt: &ReceiptRow,
    transfer_id: &str,
    asset_id: &str,
    target_library_id: &str,
    package_path: &Path,
    package_dir_text: &str,
) -> Result<Value, ApiError> {
    let value = replay_export_value(
        state,
        receipt,
        transfer_id,
        asset_id,
        target_library_id,
        package_path,
        package_dir_text,
    )?;
    Ok(value)
}

fn replay_export_value(
    state: &CoreState,
    receipt: &ReceiptRow,
    transfer_id: &str,
    asset_id: &str,
    target_library_id: &str,
    package_path: &Path,
    package_dir_text: &str,
) -> Result<Value, ApiError> {
    if receipt.peer_library_id != target_library_id || receipt.asset_id != asset_id {
        return Err(conflict(
            "transfer_id_conflict",
            "transfer_id was already used for a different export",
        ));
    }
    let detail = receipt.detail_value();
    let stored_dir = detail
        .get("package_dir")
        .and_then(Value::as_str)
        .unwrap_or("");
    if !stored_dir.is_empty() && stored_dir != package_dir_text {
        return Err(conflict(
            "transfer_params_conflict",
            "transfer_id was already exported to a different package_dir",
        )
        .with_detail("expected_package_dir", stored_dir.to_string())
        .with_detail("package_dir", package_dir_text.to_string()));
    }
    if receipt.state == "exported" {
        // Verify the package is still intact; a missing package (crash before
        // receipt commit is handled elsewhere) can be regenerated from the
        // unchanged source.
        match read_verified_package(package_path) {
            Ok((manifest, _))
                if manifest.package_digest
                    == receipt.package_digest.clone().unwrap_or_default() => {}
            Ok(_) => {
                return Err(conflict(
                    "package_corrupt",
                    "existing package does not match the export receipt",
                ));
            }
            Err(error) => {
                let missing = error.details.get("reason").and_then(Value::as_str)
                    == Some("package_not_found");
                if !missing {
                    return Err(conflict(
                        "package_corrupt",
                        "existing package failed verification",
                    )
                    .with_detail("package_error", error.to_string()));
                }
                // Regenerate the package from the unchanged source.
                let exported_at = detail
                    .get("exported_at")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| receipt.created_at.clone());
                let snapshot = {
                    let conn = state.db.lock();
                    build_export_snapshot(
                        &conn,
                        state,
                        transfer_id,
                        asset_id,
                        target_library_id,
                        &exported_at,
                    )?
                };
                if snapshot.manifest.source_version_id
                    != receipt.source_version_id.clone().unwrap_or_default()
                    || snapshot.manifest.metadata_revision
                        != receipt.metadata_revision.unwrap_or_default()
                {
                    return Err(
                        conflict("source_changed", "source asset changed after export")
                            .with_detail(
                                "expected",
                                json!({
                                    "source_version_id": receipt.source_version_id,
                                    "metadata_revision": receipt.metadata_revision,
                                }),
                            )
                            .with_detail(
                                "current",
                                json!({
                                    "source_version_id": snapshot.manifest.source_version_id,
                                    "metadata_revision": snapshot.manifest.metadata_revision,
                                }),
                            ),
                    );
                }
                let mut snapshot = snapshot;
                snapshot.manifest.package_digest =
                    receipt.package_digest.clone().unwrap_or_default();
                if manifest_digest(&snapshot.manifest, &snapshot.blob_sizes)?
                    != snapshot.manifest.package_digest
                {
                    return Err(conflict(
                        "source_changed",
                        "source asset no longer matches the exported package digest",
                    ));
                }
                verify_source_blobs(state, &snapshot)?;
                publish_package(
                    state,
                    package_path,
                    &snapshot.manifest,
                    &snapshot.blob_sizes,
                )?;
                // Receipt already exists; no state change required.
            }
        }
    }
    let version_ids: Vec<String> = detail
        .get("version_ids")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let result = TransferExportResult {
        transfer_id: receipt.transfer_id.clone(),
        asset_id: receipt.asset_id.clone(),
        source_library_id: state.library_id().to_string(),
        target_library_id: receipt.peer_library_id.clone(),
        package_dir: if stored_dir.is_empty() {
            package_dir_text.to_string()
        } else {
            stored_dir.to_string()
        },
        package_digest: receipt.package_digest.clone().unwrap_or_default(),
        source_version_id: receipt.source_version_id.clone().unwrap_or_default(),
        metadata_revision: receipt.metadata_revision.unwrap_or_default(),
        version_ids,
        file_count: detail
            .get("file_count")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        total_size_bytes: detail
            .get("total_size_bytes")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        state: receipt.state.clone(),
        already_exported: true,
    };
    serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
}

fn check_import_version_id_conflicts(
    conn: &Connection,
    manifest: &TransferManifest,
) -> Result<(), ApiError> {
    if assets::load_asset(conn, &manifest.asset_id)?.is_some() {
        return Err(conflict(
            "asset_id_exists",
            "an asset with this asset_id already exists in the target library",
        )
        .with_detail("asset_id", manifest.asset_id.clone()));
    }
    for version in &manifest.versions {
        let existing: Option<String> = db::map_db(
            "transfer version_id conflict lookup",
            conn.query_row(
                "SELECT asset_id FROM asset_versions WHERE version_id = ?1",
                params![version.version_id],
                |row| row.get::<_, String>(0),
            )
            .optional(),
        )?;
        if let Some(existing_asset_id) = existing {
            return Err(conflict(
                "version_id_conflict",
                "a version with this version_id already exists in the target library",
            )
            .with_detail("version_id", version.version_id.clone())
            .with_detail("existing_asset_id", existing_asset_id)
            .with_detail("asset_id", manifest.asset_id.clone()));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// admin.transfer.import
// ---------------------------------------------------------------------------

pub(crate) fn import(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match import_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn import_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.transfer.import";
    params::check_known_keys(
        values,
        &[
            "transfer_id",
            "source_library_id",
            "package_dir",
            "placement_override",
        ],
        "transfer import params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    let placement_override = match object.get("placement_override") {
        None => None,
        Some(raw) => Some(placement::parse_placement_value(raw)?),
    };
    let parsed: TransferImportParams = params::deserialize(values)?;
    let transfer_id = validate_transfer_id(&parsed.transfer_id, "transfer_id")?;
    let source_library_id = validate_id(&parsed.source_library_id, "source_library_id")?;
    if source_library_id == state.library_id() {
        return Err(conflict(
            "same_library",
            "source and target library must be different",
        ));
    }
    let (package_path, existed) = validate_package_dir_path(state, &parsed.package_dir, true)?;
    if !existed {
        return Err(invalid(
            "package_dir",
            "package_not_found",
            "package_dir does not exist",
        ));
    }
    let package_dir_text = package_path.to_string_lossy().into_owned();

    // Verify the package completely outside any database lock.
    let (manifest, blob_sizes) = read_verified_package(&package_path)?;
    if manifest.transfer_id != transfer_id {
        return Err(conflict(
            "package_mismatch",
            "package transfer_id does not match the request",
        ));
    }
    if manifest.source_library_id != source_library_id {
        return Err(conflict(
            "package_mismatch",
            "package source_library_id does not match the request",
        ));
    }
    if manifest.target_library_id != state.library_id() {
        return Err(ApiError::new(
            ErrorCode::OutOfScope,
            "package is addressed to a different target library",
        )
        .with_detail("reason", "target_library_mismatch")
        .with_detail("expected_target_library_id", state.library_id())
        .with_detail("package_target_library_id", manifest.target_library_id));
    }
    let package_digest = manifest.package_digest.clone();
    let asset_id = manifest.asset_id.clone();
    let target_placement = placement_override
        .clone()
        .unwrap_or_else(|| manifest.asset.placement.clone());
    placement::validate_placement(&target_placement, "placement_override.path")?;

    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);

    // Check an existing import receipt before doing any blob work.
    {
        let conn = state.db.lock();
        if let Some(receipt) = load_receipt(&conn, &transfer_id, "import")? {
            return replay_import_value(
                state,
                &receipt,
                &transfer_id,
                &source_library_id,
                &asset_id,
                &package_digest,
                Some(&target_placement),
            );
        }
        if let Some(key) = idempotency_key
            && let Some(replayed) =
                store::check_idempotency(&conn, &principal, METHOD, key, &hash, now)?
        {
            return Ok(replayed);
        }
        check_import_version_id_conflicts(&conn, &manifest)?;
    }

    // Stage all blobs into the target content-addressed store outside locks.
    let mut placed: Vec<blob::PlacedBlob> = Vec::with_capacity(blob_sizes.len());
    for (sha, size) in &blob_sizes {
        let source = package_path.join("blobs").join(sha);
        let staged = blob::stage_raw_source_file(
            state.library.root(),
            &source,
            sha.clone(),
            "application/octet-stream".to_string(),
        )?;
        if staged.sha256 != *sha || staged.size_bytes != *size {
            return Err(invalid(
                "package_dir",
                "blob_digest_mismatch",
                "package blob changed during staging",
            ));
        }
        let placed_blob = staged.finalize()?;
        if placed_blob.sha256 != *sha || placed_blob.size_bytes != *size {
            return Err(invalid(
                "package_dir",
                "blob_digest_mismatch",
                "placed blob does not match the package",
            ));
        }
        placed.push(placed_blob);
    }

    let version_ids: Vec<String> = manifest
        .versions
        .iter()
        .map(|version| version.version_id.clone())
        .collect();
    let result = TransferImportResult {
        transfer_id: transfer_id.clone(),
        asset_id: asset_id.clone(),
        source_library_id: source_library_id.clone(),
        target_library_id: state.library_id().to_string(),
        version_ids: version_ids.clone(),
        current_version_id: manifest.source_version_id.clone(),
        placement: target_placement.clone(),
        imported: true,
        already_imported: false,
        package_digest: package_digest.clone(),
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| db::internal_error("result encode", error))?;

    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
        drop(conn);
        drop(placed);
        return Ok(replayed);
    }
    // Another import may have won a race while we staged blobs.
    if let Some(receipt) = load_receipt(&tx, &transfer_id, "import")? {
        let value = replay_import_value(
            state,
            &receipt,
            &transfer_id,
            &source_library_id,
            &asset_id,
            &package_digest,
            Some(&target_placement),
        )?;
        db::map_db("transaction commit", tx.commit())?;
        drop(conn);
        drop(placed);
        return Ok(value);
    }
    if assets::load_asset(&tx, &asset_id)?.is_some() {
        return Err(conflict(
            "asset_id_exists",
            "an asset with this asset_id already exists in the target library",
        )
        .with_detail("asset_id", asset_id));
    }
    check_import_version_id_conflicts(&tx, &manifest)?;
    if let Some(owner) = placement::find_active_placement_owner(&tx, &target_placement.path, None)?
    {
        return Err(placement::placement_conflict_error(
            &owner,
            &target_placement.path,
        ));
    }

    let import_actor = auth.event_actor();
    insert_imported_asset(&tx, &manifest, &target_placement, &now_text, &import_actor)?;
    let collections = apply_import_collections(&tx, auth, &manifest, request_id, &now_text)?;
    let import_detail = json!({
        "package_dir": package_dir_text,
        "version_ids": version_ids,
        "current_version_id": manifest.source_version_id,
        "placement": { "path": target_placement.path },
        "placement_overridden": placement_override.is_some(),
        "collections": collections,
        "imported_at": now_text,
    });
    insert_receipt(
        &tx,
        &transfer_id,
        "import",
        &source_library_id,
        &asset_id,
        Some(&manifest.source_version_id),
        Some(manifest.metadata_revision),
        Some(&package_digest),
        "imported",
        &import_detail,
        &now_text,
    )?;
    let resource = format!("asset:{asset_id}");
    store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some(&resource),
            "ok",
            None,
            json!({
                "transfer_id": transfer_id,
                "asset_id": asset_id,
                "source_library_id": source_library_id,
                "target_library_id": state.library_id(),
                "package_dir": package_dir_text,
                "package_digest": package_digest,
                "source_version_id": manifest.source_version_id,
                "metadata_revision": manifest.metadata_revision,
                "version_ids": version_ids,
                "placement": { "path": target_placement.path },
                "collections": collections,
            }),
        ),
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    store::insert_event(
        &tx,
        "transfer.imported",
        &now_text,
        &json!({
            "transfer_id": transfer_id,
            "asset_id": asset_id,
            "source_library_id": source_library_id,
            "target_library_id": state.library_id(),
            "package_digest": package_digest,
            "source_version_id": manifest.source_version_id,
            "metadata_revision": manifest.metadata_revision,
            "version_ids": version_ids,
            "placement": { "path": target_placement.path },
            "actor": auth.event_actor(),
        }),
    )
    .map_err(|error| db::internal_error("event insert", error))?;
    if let Some(key) = idempotency_key {
        store::record_idempotency(
            &tx,
            &principal,
            METHOD,
            key,
            &hash,
            &value,
            &now_text,
            now + IDEMPOTENCY_RETENTION_SECONDS as i64,
        )?;
    }
    crate::fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    drop(placed);
    crate::fault::trigger("response.after_commit_before_send");

    // Best-effort derived rebuild outside the transaction; imported authority
    // rows stay committed even if a derivation pass fails.
    if let Err(error) = crate::search::reconcile_search_index(state) {
        crate::log::warn(
            "transfer_search_reconcile_failed",
            &[
                ("error_code", Value::String(error.code.as_str().to_string())),
                ("message", Value::String(error.message.clone())),
            ],
        );
    }
    Ok(value)
}

fn replay_import_value(
    state: &CoreState,
    receipt: &ReceiptRow,
    transfer_id: &str,
    source_library_id: &str,
    asset_id: &str,
    package_digest: &str,
    requested_placement: Option<&Placement>,
) -> Result<Value, ApiError> {
    if receipt.peer_library_id != source_library_id || receipt.asset_id != asset_id {
        return Err(conflict(
            "transfer_id_conflict",
            "transfer_id was already used for a different import",
        ));
    }
    if receipt.package_digest.as_deref() != Some(package_digest) {
        return Err(conflict(
            "package_digest_mismatch",
            "transfer_id was already imported with a different package",
        ));
    }
    let detail = receipt.detail_value();
    let placement_value = detail
        .get("placement")
        .cloned()
        .or_else(|| requested_placement.map(|placement| json!({ "path": placement.path })))
        .unwrap_or_else(|| json!({ "path": "/" }));
    let placement: Placement = serde_json::from_value(placement_value)
        .map_err(|error| db::internal_error("transfer import placement decode", error))?;
    if let Some(requested) = requested_placement
        && requested.path != placement.path
    {
        return Err(conflict(
            "transfer_params_conflict",
            "transfer_id was already imported with a different placement",
        )
        .with_detail("expected_placement", placement.path)
        .with_detail("placement_override", requested.path.clone()));
    }
    let version_ids: Vec<String> = detail
        .get("version_ids")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let current_version_id = detail
        .get("current_version_id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| receipt.source_version_id.clone())
        .unwrap_or_default();
    let result = TransferImportResult {
        transfer_id: transfer_id.to_string(),
        asset_id: receipt.asset_id.clone(),
        source_library_id: receipt.peer_library_id.clone(),
        target_library_id: state.library_id().to_string(),
        version_ids,
        current_version_id,
        placement,
        imported: false,
        already_imported: true,
        package_digest: package_digest.to_string(),
    };
    serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
}

fn insert_imported_asset(
    conn: &Connection,
    manifest: &TransferManifest,
    target_placement: &Placement,
    now_text: &str,
    actor: &Value,
) -> Result<(), ApiError> {
    let metadata_fields = &manifest.asset.metadata.fields;
    let scenes_a = serde_json::to_string(&metadata_fields.applicable_scenes)
        .map_err(|error| db::internal_error("scene encode", error))?;
    let scenes_b = serde_json::to_string(&metadata_fields.avoid_scenes)
        .map_err(|error| db::internal_error("scene encode", error))?;
    let tags_json = serde_json::to_string(&metadata_fields.tags)
        .map_err(|error| db::internal_error("tags encode", error))?;
    let created_by_json = serde_json::to_string(&manifest.asset.created_by)
        .map_err(|error| db::internal_error("created_by encode", error))?;
    db::map_db(
        "transfer asset insert",
        conn.execute(
            "INSERT INTO assets(
                asset_id, asset_class, lifecycle, placement_path, current_version_id,
                metadata_revision, title, summary, description, category, series,
                applicable_scenes_json, avoid_scenes_json, notes, tags_json,
                created_at, updated_at, trashed_at, purge_after, purge_after_epoch,
                created_by_json
             ) VALUES (?1, ?2, 'active', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                       ?15, ?16, NULL, NULL, NULL, ?17)",
            params![
                manifest.asset_id,
                assets::asset_class_as_str(manifest.asset_class),
                target_placement.path,
                manifest.source_version_id,
                manifest.metadata_revision as i64,
                metadata_fields.title,
                metadata_fields.summary,
                metadata_fields.description,
                metadata_fields.category,
                metadata_fields.series,
                scenes_a,
                scenes_b,
                metadata_fields.notes,
                tags_json,
                manifest.asset.created_at,
                manifest.asset.updated_at,
                created_by_json,
            ],
        ),
    )?;
    for version in &manifest.versions {
        insert_imported_version(conn, &manifest.asset_id, version)?;
    }
    for (field, source) in &manifest.asset.metadata.field_sources {
        let source_json = serde_json::to_string(source)
            .map_err(|error| db::internal_error("field source encode", error))?;
        db::map_db(
            "transfer field source insert",
            conn.execute(
                "INSERT INTO metadata_field_sources(asset_id, field, source_json)
                 VALUES (?1, ?2, ?3)",
                params![manifest.asset_id, field, source_json],
            ),
        )?;
    }
    for entry in &manifest.asset.metadata.history {
        let source_json = serde_json::to_string(&entry.source)
            .map_err(|error| db::internal_error("history source encode", error))?;
        let changes_json = serde_json::to_string(&entry.changes)
            .map_err(|error| db::internal_error("history changes encode", error))?;
        db::map_db(
            "transfer history insert",
            conn.execute(
                "INSERT INTO metadata_history(asset_id, revision, at, source_json, changes_json)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    manifest.asset_id,
                    entry.revision as i64,
                    entry.at,
                    source_json,
                    changes_json
                ],
            ),
        )?;
    }
    let relation_source = manifest
        .asset
        .metadata
        .field_sources
        .get("relations")
        .cloned()
        .unwrap_or_else(|| import_field_source(now_text));
    let relation_source_json = serde_json::to_string(&relation_source)
        .map_err(|error| db::internal_error("relation source encode", error))?;
    for relation in &manifest.asset.relations {
        db::map_db(
            "transfer relation insert",
            conn.execute(
                "INSERT INTO asset_relations(asset_id, kind, target_asset_id, source_json)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    manifest.asset_id,
                    relation.kind.as_str(),
                    relation.asset_id,
                    relation_source_json
                ],
            ),
        )?;
    }
    if let Some(derivation) = &manifest.asset.derivation {
        let selection_json = serde_json::to_string(&derivation.selection)
            .map_err(|error| db::internal_error("derivation selection encode", error))?;
        let params_json = serde_json::to_string(&derivation.params)
            .map_err(|error| db::internal_error("derivation params encode", error))?;
        let delivery_id = match &derivation.source_delivery_id {
            Some(delivery_id) => {
                let exists: bool = db::map_db(
                    "transfer derivation delivery lookup",
                    conn.query_row(
                        "SELECT COUNT(*) > 0 FROM export_deliveries WHERE delivery_id = ?1",
                        params![delivery_id],
                        |row| row.get::<_, i64>(0).map(|value| value > 0),
                    ),
                )?;
                exists.then_some(delivery_id.clone())
            }
            None => None,
        };
        let delivery_index = delivery_id
            .as_ref()
            .and(derivation.source_delivery_item_index);
        db::map_db(
            "transfer derivation insert",
            conn.execute(
                "INSERT INTO asset_derivations(
                    child_asset_id, source_asset_id, source_version_id, selection_json,
                    processor_id, processor_version, params_json, source_delivery_id,
                    source_delivery_item_index, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    manifest.asset_id,
                    derivation.source_asset_id,
                    derivation.source_version_id,
                    selection_json,
                    derivation.processor.id,
                    derivation.processor.version,
                    params_json,
                    delivery_id,
                    delivery_index.map(|value| value as i64),
                    derivation.created_at,
                ],
            ),
        )?;
    }
    insert_imported_rights(conn, &manifest.asset_id, &manifest.asset.rights)?;
    store::insert_event(
        conn,
        "asset.created",
        now_text,
        &json!({
            "asset_id": manifest.asset_id,
            "version_id": manifest.source_version_id,
            "origin": "transfer_import",
            "transfer_id": manifest.transfer_id,
            "actor": actor,
        }),
    )
    .map_err(|error| db::internal_error("event insert", error))?;
    for version in &manifest.versions {
        store::insert_outbox(
            conn,
            "derived.version_stats",
            &json!({ "asset_id": manifest.asset_id, "version_id": version.version_id }),
            now_text,
        )
        .map_err(|error| db::internal_error("outbox insert", error))?;
        store::insert_outbox(
            conn,
            "derived.preview",
            &json!({ "asset_id": manifest.asset_id, "version_id": version.version_id }),
            now_text,
        )
        .map_err(|error| db::internal_error("outbox insert", error))?;
    }
    store::set_setting(conn, "search_documents_reconcile", "true")?;
    store::bump_index_generation(conn)?;
    Ok(())
}

fn import_field_source(now_text: &str) -> shiori_api::FieldSource {
    shiori_api::FieldSource {
        kind: shiori_api::FieldSourceKind::Admin,
        principal_id: Some("transfer_import".to_string()),
        session_id: None,
        adapter: Some("shiori-hub".to_string()),
        written_at: now_text.to_string(),
        based_on_version_id: None,
        review_status: Some(shiori_api::ReviewStatus::Accepted),
        reviewed_at: None,
        reviewer_id: None,
        policy: Some("transfer_import".to_string()),
        promotion_batch: None,
    }
}

fn insert_imported_version(
    conn: &Connection,
    asset_id: &str,
    version: &PackageVersion,
) -> Result<(), ApiError> {
    let created_by_json = serde_json::to_string(&version.created_by)
        .map_err(|error| db::internal_error("created_by encode", error))?;
    let facts_json = serde_json::to_string(&version.technical_facts)
        .map_err(|error| db::internal_error("facts encode", error))?;
    let frame_map_json = serde_json::to_string(&version.frame_map)
        .map_err(|error| db::internal_error("frame map encode", error))?;
    let sequences_json = serde_json::to_string(&version.sequences)
        .map_err(|error| db::internal_error("sequences encode", error))?;
    let summary_json = serde_json::to_string(&version.summary)
        .map_err(|error| db::internal_error("summary encode", error))?;
    db::map_db(
        "transfer version insert",
        conn.execute(
            "INSERT INTO asset_versions(
                version_id, asset_id, version_number, origin, created_at, created_by_json,
                technical_facts_json, frame_map_json, sequences_json, default_sequence,
                frame_structure_summary_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                version.version_id,
                asset_id,
                version.version_number as i64,
                assets::origin_as_str(version.origin),
                version.created_at,
                created_by_json,
                facts_json,
                frame_map_json,
                sequences_json,
                version.default_sequence,
                summary_json,
            ],
        ),
    )?;
    let mut file_refs: Vec<&PackageFileRef> = version.file_refs.iter().collect();
    file_refs.sort_by_key(|file_ref| file_ref.position);
    for file_ref in file_refs {
        let facts_json = match &file_ref.technical_facts {
            Some(facts) => Some(
                serde_json::to_string(facts)
                    .map_err(|error| db::internal_error("file facts encode", error))?,
            ),
            None => None,
        };
        db::map_db(
            "transfer file ref insert",
            conn.execute(
                "INSERT INTO version_file_refs(
                    version_id, role, ordinal, position, name, mime, blob_sha256, size_bytes,
                    technical_facts_json, relative_path
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    version.version_id,
                    assets::role_as_str(file_ref.role),
                    file_ref.ordinal as i64,
                    file_ref.position as i64,
                    file_ref.name,
                    file_ref.mime,
                    file_ref.blob_sha256,
                    file_ref.size_bytes as i64,
                    facts_json,
                    file_ref.relative_path,
                ],
            ),
        )?;
        assets::ensure_blob_row(
            conn,
            &file_ref.blob_sha256,
            file_ref.size_bytes,
            &version.created_at,
        )?;
    }
    Ok(())
}

fn insert_imported_rights(
    conn: &Connection,
    asset_id: &str,
    rights: &PackageRights,
) -> Result<(), ApiError> {
    let fetch = |field: RightsField| -> (i64, Option<String>) {
        let value = rights
            .fields
            .get(field.as_str())
            .cloned()
            .unwrap_or_default();
        (i64::from(value.known), value.value)
    };
    let (sc_k, sc_v) = fetch(RightsField::SourceCredential);
    let (ls_k, ls_v) = fetch(RightsField::LicenseScope);
    let (vf_k, vf_v) = fetch(RightsField::ValidFrom);
    let (vu_k, vu_v) = fetch(RightsField::ValidUntil);
    let (rp_k, rp_v) = fetch(RightsField::ResponsibleParty);
    let (rs_k, rs_v) = fetch(RightsField::ReviewStatus);
    let (note_k, note_v) = fetch(RightsField::Note);
    let review_text = rs_v.unwrap_or_else(|| "unknown".to_string());
    let updated_by_json = serde_json::to_string(&rights.updated_by)
        .map_err(|error| db::internal_error("rights updated_by encode", error))?;
    db::map_db(
        "transfer rights insert",
        conn.execute(
            "INSERT INTO asset_rights(
                asset_id, source_credential_known, source_credential,
                license_scope_known, license_scope,
                valid_from_known, valid_from, valid_from_epoch,
                valid_until_known, valid_until, valid_until_epoch,
                responsible_party_known, responsible_party,
                review_status_known, review_status,
                note_known, note, revision, updated_at, updated_by_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
            params![
                asset_id,
                sc_k,
                sc_v,
                ls_k,
                ls_v,
                vf_k,
                vf_v,
                rights.valid_from_epoch,
                vu_k,
                vu_v,
                rights.valid_until_epoch,
                rp_k,
                rp_v,
                rs_k,
                review_text,
                note_k,
                note_v,
                rights.revision as i64,
                rights.updated_at,
                updated_by_json,
            ],
        ),
    )?;
    for entry in &rights.history {
        let source_json = serde_json::to_string(&entry.source)
            .map_err(|error| db::internal_error("rights source encode", error))?;
        let changes_json = serde_json::to_string(&entry.changes)
            .map_err(|error| db::internal_error("rights changes encode", error))?;
        db::map_db(
            "transfer rights history insert",
            conn.execute(
                "INSERT INTO asset_rights_history(
                    asset_id, revision, at, source_json, changes_json, batch_id
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    asset_id,
                    entry.revision as i64,
                    entry.at,
                    source_json,
                    changes_json,
                    entry.batch_id,
                ],
            ),
        )?;
    }
    Ok(())
}

fn apply_import_collections(
    conn: &Connection,
    auth: &AuthContext,
    manifest: &TransferManifest,
    request_id: &str,
    now_text: &str,
) -> Result<Vec<Value>, ApiError> {
    let mut applied = Vec::new();
    let actor_json = serde_json::to_string(&auth.actor_ref())
        .map_err(|error| db::internal_error("actor encode", error))?;
    let source = import_field_source(now_text);
    let source_json = serde_json::to_string(&source)
        .map_err(|error| db::internal_error("field source encode", error))?;
    let mut has_membership = false;
    for collection in &manifest.asset.collections {
        let existing: Option<(String, String, i64)> = db::map_db(
            "transfer collection lookup",
            conn.query_row(
                "SELECT collection_id, name, revision FROM collections WHERE name = ?1",
                params![collection.name],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional(),
        )?;
        let (collection_id, target_revision, created) = match existing {
            Some((id, _, revision)) => (id, revision.max(0) as u64, false),
            None => {
                let id = uuid::Uuid::new_v4().to_string();
                db::map_db(
                    "transfer collection insert",
                    conn.execute(
                        "INSERT INTO collections(
                            collection_id, name, description, revision,
                            created_at, updated_at, created_by_json
                         ) VALUES (?1, ?2, ?3, 1, ?4, ?4, ?5)",
                        params![
                            id,
                            collection.name,
                            collection.description,
                            now_text,
                            actor_json
                        ],
                    ),
                )?;
                store::insert_event(
                    conn,
                    "collection.created",
                    now_text,
                    &json!({
                        "collection_id": id,
                        "name": collection.name,
                        "revision": 1,
                        "actor": auth.event_actor(),
                    }),
                )
                .map_err(|error| db::internal_error("event insert", error))?;
                let resource = format!("collection:{id}");
                store::insert_audit(
                    conn,
                    &auth.audit_record(
                        now_text,
                        request_id,
                        "admin.transfer.import",
                        Some(&resource),
                        "ok",
                        None,
                        json!({
                            "op": "create",
                            "collection_id": id,
                            "name": collection.name,
                            "transfer_id": manifest.transfer_id,
                        }),
                    ),
                )
                .map_err(|error| db::internal_error("audit insert", error))?;
                (id, 1u64, true)
            }
        };
        let already_member: bool = db::map_db(
            "transfer collection member lookup",
            conn.query_row(
                "SELECT COUNT(*) > 0 FROM collection_members
                 WHERE collection_id = ?1 AND asset_id = ?2",
                params![collection_id, manifest.asset_id],
                |row| row.get::<_, i64>(0).map(|value| value > 0),
            ),
        )?;
        if !already_member {
            db::map_db(
                "transfer collection member insert",
                conn.execute(
                    "INSERT INTO collection_members(collection_id, asset_id, added_at, added_by_json)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![collection_id, manifest.asset_id, now_text, actor_json],
                ),
            )?;
            let next_revision = target_revision.saturating_add(1);
            db::map_db(
                "transfer collection revision bump",
                conn.execute(
                    "UPDATE collections SET revision = ?1, updated_at = ?2
                     WHERE collection_id = ?3",
                    params![next_revision as i64, now_text, collection_id],
                ),
            )?;
            store::insert_event(
                conn,
                "collection.updated",
                now_text,
                &json!({
                    "collection_id": collection_id,
                    "revision": next_revision,
                    "added": [manifest.asset_id],
                    "removed": [],
                    "actor": auth.event_actor(),
                }),
            )
            .map_err(|error| db::internal_error("event insert", error))?;
            let resource = format!("collection:{collection_id}");
            store::insert_audit(
                conn,
                &auth.audit_record(
                    now_text,
                    request_id,
                    "admin.transfer.import",
                    Some(&resource),
                    "ok",
                    None,
                    json!({
                        "op": "add_members",
                        "collection_id": collection_id,
                        "added": [manifest.asset_id],
                        "removed": [],
                        "transfer_id": manifest.transfer_id,
                    }),
                ),
            )
            .map_err(|error| db::internal_error("audit insert", error))?;
            has_membership = true;
        }
        applied.push(json!({
            "source_collection_id": collection.collection_id,
            "target_collection_id": collection_id,
            "name": collection.name,
            "created": created,
            "added": !already_member,
        }));
    }
    let field_source_exists: bool = db::map_db(
        "transfer collections source lookup",
        conn.query_row(
            "SELECT COUNT(*) > 0 FROM metadata_field_sources
             WHERE asset_id = ?1 AND field = 'collections'",
            params![manifest.asset_id],
            |row| row.get::<_, i64>(0).map(|value| value > 0),
        ),
    )?;
    if has_membership && !field_source_exists {
        db::map_db(
            "transfer collections source insert",
            conn.execute(
                "INSERT INTO metadata_field_sources(asset_id, field, source_json)
                 VALUES (?1, 'collections', ?2)",
                params![manifest.asset_id, source_json],
            ),
        )?;
    }
    Ok(applied)
}

// ---------------------------------------------------------------------------
// admin.transfer.finalize
// ---------------------------------------------------------------------------

pub(crate) fn finalize(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match finalize_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn finalize_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.transfer.finalize";
    params::check_known_keys(
        values,
        &["transfer_id", "target_library_id", "package_digest"],
        "transfer finalize params",
    )?;
    let parsed: TransferFinalizeParams = params::deserialize(values)?;
    let transfer_id = validate_transfer_id(&parsed.transfer_id, "transfer_id")?;
    let target_library_id = validate_id(&parsed.target_library_id, "target_library_id")?;
    if !is_digest(&parsed.package_digest) {
        return Err(invalid(
            "package_digest",
            "invalid_value",
            "package_digest must be 64 lowercase hex characters",
        ));
    }
    if target_library_id == state.library_id() {
        return Err(conflict(
            "same_library",
            "source and target library must be different",
        ));
    }
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);

    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let Some(receipt) = load_receipt(&tx, &transfer_id, "export")? else {
        return Err(not_found(
            "transfer_not_found",
            "export receipt for transfer_id was not found",
        ));
    };
    if receipt.peer_library_id != target_library_id {
        return Err(conflict(
            "target_library_mismatch",
            "export receipt is for a different target library",
        )
        .with_detail("expected_target_library_id", receipt.peer_library_id)
        .with_detail("target_library_id", target_library_id));
    }
    if receipt.package_digest.as_deref() != Some(parsed.package_digest.as_str()) {
        return Err(conflict(
            "package_digest_mismatch",
            "export receipt package_digest does not match",
        )
        .with_detail("expected_package_digest", receipt.package_digest)
        .with_detail("package_digest", parsed.package_digest));
    }
    let detail = receipt.detail_value();
    if receipt.state == "finalized" {
        let lifecycle = finalize_lifecycle_from_detail(&detail);
        let result = TransferFinalizeResult {
            transfer_id: transfer_id.clone(),
            asset_id: receipt.asset_id.clone(),
            target_library_id: target_library_id.clone(),
            lifecycle,
            finalized: true,
            already_finalized: true,
        };
        let value = serde_json::to_value(&result)
            .map_err(|error| db::internal_error("result encode", error))?;
        if let Some(key) = idempotency_key {
            store::record_idempotency(
                &tx,
                &principal,
                METHOD,
                key,
                &hash,
                &value,
                &now_text,
                now + IDEMPOTENCY_RETENTION_SECONDS as i64,
            )?;
        }
        db::map_db("transaction commit", tx.commit())?;
        return Ok(value);
    }
    let Some(asset) = assets::load_asset(&tx, &receipt.asset_id)? else {
        return Err(not_found(
            "asset_not_found",
            "source asset for transfer no longer exists",
        ));
    };
    if asset.lifecycle == LifecycleState::Purged {
        return Err(not_found(
            "asset_not_found",
            "source asset has already been purged",
        ));
    }
    if asset.lifecycle == LifecycleState::Trashed {
        return Err(conflict(
            "asset_not_active",
            "source asset was trashed by another operation",
        )
        .with_detail("current_lifecycle", json!(asset.lifecycle)));
    }
    let expected_version = receipt.source_version_id.clone().unwrap_or_default();
    let expected_revision = receipt.metadata_revision.unwrap_or_default();
    let current_version = asset.current_version_id.clone().unwrap_or_default();
    if current_version != expected_version || asset.metadata_revision != expected_revision {
        return Err(conflict(
            "source_changed",
            "source asset changed after export; finalize refused",
        )
        .with_detail(
            "expected",
            json!({
                "source_version_id": expected_version,
                "metadata_revision": expected_revision,
            }),
        )
        .with_detail(
            "current",
            json!({
                "current_version_id": current_version,
                "metadata_revision": asset.metadata_revision,
            }),
        ));
    }
    let retention = crate::retention::retention_seconds(&tx)?;
    let purge_epoch = now.saturating_add(retention as i64);
    let purge_after = crate::time::format_epoch(purge_epoch);
    db::map_db(
        "transfer finalize asset trash",
        tx.execute(
            "UPDATE assets
             SET lifecycle = 'trashed', trashed_at = ?1, trashed_at_epoch = ?2,
                 purge_after = ?3, purge_after_epoch = ?4, updated_at = ?1
             WHERE asset_id = ?5",
            params![now_text, now, purge_after, purge_epoch, receipt.asset_id],
        ),
    )?;
    let mut new_detail = match detail {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    new_detail.insert("finalized_at".to_string(), Value::String(now_text.clone()));
    new_detail.insert(
        "lifecycle".to_string(),
        json!({
            "status": "trashed",
            "trashed_at": now_text,
            "purge_after": purge_after,
        }),
    );
    new_detail.insert("auto_trashed".to_string(), Value::Bool(true));
    let detail_value = Value::Object(new_detail);
    update_receipt_state(
        &tx,
        &transfer_id,
        "export",
        "finalized",
        &detail_value,
        &now_text,
    )?;
    let resource = format!("asset:{}", receipt.asset_id);
    store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some(&resource),
            "ok",
            None,
            json!({
                "action": "transfer.finalized",
                "transfer_id": transfer_id,
                "asset_id": receipt.asset_id,
                "target_library_id": target_library_id,
                "package_digest": parsed.package_digest,
                "lifecycle": "trashed",
                "purge_after": purge_after,
                "source_version_id": expected_version,
                "metadata_revision": expected_revision,
            }),
        ),
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    store::insert_outbox(
        &tx,
        "derived.lifecycle_stats",
        &json!({ "asset_id": receipt.asset_id, "lifecycle": "trashed" }),
        &now_text,
    )
    .map_err(|error| db::internal_error("outbox insert", error))?;
    store::insert_event(
        &tx,
        "asset.trashed",
        &now_text,
        &json!({
            "asset_id": receipt.asset_id,
            "trashed_at": now_text,
            "purge_after": purge_after,
            "transfer_id": transfer_id,
        }),
    )
    .map_err(|error| db::internal_error("event insert", error))?;
    store::bump_index_generation(&tx)?;
    let result = TransferFinalizeResult {
        transfer_id: transfer_id.clone(),
        asset_id: receipt.asset_id.clone(),
        target_library_id: target_library_id.clone(),
        lifecycle: LifecycleInfo {
            status: LifecycleState::Trashed,
            trashed_at: Some(now_text.clone()),
            purge_after: Some(purge_after),
        },
        finalized: true,
        already_finalized: false,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| db::internal_error("result encode", error))?;
    if let Some(key) = idempotency_key {
        store::record_idempotency(
            &tx,
            &principal,
            METHOD,
            key,
            &hash,
            &value,
            &now_text,
            now + IDEMPOTENCY_RETENTION_SECONDS as i64,
        )?;
    }
    crate::fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    crate::fault::trigger("response.after_commit_before_send");
    Ok(value)
}

fn finalize_lifecycle_from_detail(detail: &Value) -> LifecycleInfo {
    let Some(lifecycle) = detail.get("lifecycle") else {
        return LifecycleInfo {
            status: LifecycleState::Trashed,
            trashed_at: detail
                .get("finalized_at")
                .and_then(Value::as_str)
                .map(str::to_string),
            purge_after: None,
        };
    };
    let status = lifecycle
        .get("status")
        .and_then(Value::as_str)
        .and_then(assets::parse_lifecycle)
        .unwrap_or(LifecycleState::Trashed);
    LifecycleInfo {
        status,
        trashed_at: lifecycle
            .get("trashed_at")
            .and_then(Value::as_str)
            .map(str::to_string),
        purge_after: lifecycle
            .get("purge_after")
            .and_then(Value::as_str)
            .map(str::to_string),
    }
}

// ---------------------------------------------------------------------------
// admin.transfer.status
// ---------------------------------------------------------------------------

pub(crate) fn status(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    match status_inner(state, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn status_inner(state: &CoreState, values: &Value) -> Result<Value, ApiError> {
    params::check_known_keys(values, &["transfer_id"], "transfer status params")?;
    let parsed: TransferStatusParams = params::deserialize(values)?;
    let transfer_id = validate_transfer_id(&parsed.transfer_id, "transfer_id")?;
    let conn = state.db.lock();
    let export = load_receipt(&conn, &transfer_id, "export")?;
    let import = load_receipt(&conn, &transfer_id, "import")?;
    let mut receipts = Vec::new();
    if let Some(receipt) = &export {
        receipts.push(receipt.view());
    }
    if let Some(receipt) = &import {
        receipts.push(receipt.view());
    }
    let result = TransferStatusResult {
        transfer_id,
        receipts,
        export: export.as_ref().map(ReceiptRow::view),
        import: import.as_ref().map(ReceiptRow::view),
    };
    serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
}
