//! Cross-library transfer coordination: plan, step execution, interruption
//! recovery, status and listing.
//!
//! The target library always imports and verifies the package before the hub
//! asks the source library to finalize (trash) its asset. Every completed step
//! is persisted atomically so resume can reconcile Core receipts and continue.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shiori_api::{
    ApiClient, AssetGetRequest, AssetView, AssetsGetParams, AssetsGetResult, LifecycleState,
    Placement, TransferAssetInfo, TransferBlocker, TransferExportParams, TransferExportResult,
    TransferFinalizeParams, TransferFinalizeResult, TransferImportParams, TransferImportResult,
    TransferPreflightParams, TransferReceiptView, TransferStatusParams, TransferStatusResult,
};

use crate::Hub;
use crate::error::{HubError, core_client_error};
use crate::library::resolve_library_for_tenant;
use crate::session::{connect_verified_admin, open_data_session};
use crate::state::{
    HubState, LibraryRecord, LibraryRef, TransferRecord, TransferStep, now_rfc3339,
    push_audit_for_tenant,
};
use crate::tenant::tenant_quota;

const VALID_STOP_AFTER: &[&str] = &["export", "import", "finalize"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferPlanParams {
    pub source: String,
    pub target: String,
    pub asset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement_override: Option<Placement>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferPlanResult {
    pub transfer_id: String,
    pub package_dir: String,
    pub source: LibraryRef,
    pub target: LibraryRef,
    pub asset_id: String,
    pub asset_class: shiori_api::AssetClass,
    pub source_version_id: String,
    pub metadata_revision: u64,
    pub placement: Placement,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement_override: Option<Placement>,
    pub file_count: u64,
    pub total_size_bytes: u64,
    pub ready: bool,
    #[serde(default)]
    pub blockers: Vec<TransferBlocker>,
    pub steps: Vec<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TransferCommitParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement_override: Option<Placement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_after: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferStatusView {
    #[serde(flatten)]
    pub record: TransferRecord,
    pub source_online: bool,
    pub target_online: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_receipt: Option<TransferReceiptView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_receipt: Option<TransferReceiptView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_asset: Option<TransferAssetInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_asset: Option<TransferAssetInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<bool>,
    #[serde(default)]
    pub verification: Vec<String>,
}

pub type TransferCommitResult = TransferStatusView;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferListResult {
    pub transfers: Vec<TransferRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferResumeItem {
    pub transfer_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<TransferStatusView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<HubError>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferResumeResult {
    pub items: Vec<TransferResumeItem>,
}

fn same_library(left: &LibraryRecord, right: &LibraryRecord) -> bool {
    left.library_id == right.library_id
}

fn validate_stop_after(value: Option<&str>) -> Result<Option<String>, HubError> {
    match value {
        None => Ok(None),
        Some(text) if VALID_STOP_AFTER.contains(&text) => Ok(Some(text.to_string())),
        Some(text) => Err(HubError::new(
            "invalid_request",
            "stop_after must be export, import or finalize",
        )
        .with_detail("field", "stop_after")
        .with_detail("reason", "invalid_value")
        .with_detail("value", text.to_string())),
    }
}

fn validate_transfer_id_text(raw: &str) -> Result<String, HubError> {
    let valid = !raw.is_empty()
        && raw.chars().count() <= 128
        && raw
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | ':' | '-'));
    if !valid {
        return Err(HubError::new("invalid_request", "transfer_id is invalid")
            .with_detail("field", "transfer_id")
            .with_detail("reason", "invalid_value"));
    }
    Ok(raw.to_string())
}

fn package_dir_for(hub_dir: &Path, transfer_id: &str) -> String {
    hub_dir
        .join("transfers")
        .join(transfer_id)
        .join("package")
        .to_string_lossy()
        .into_owned()
}

fn hub_portable_segment_invalid(segment: &str) -> bool {
    if segment.is_empty() || matches!(segment, "." | "..") {
        return true;
    }
    if segment.ends_with(' ') || segment.ends_with('.') {
        return true;
    }
    if segment
        .chars()
        .any(|ch| ch == '\\' || ch == ':' || ch == '\0' || (ch as u32) < 0x20 || ch == '\u{7f}')
    {
        return true;
    }
    let stem = segment
        .split('.')
        .next()
        .unwrap_or(segment)
        .trim_end_matches([' ', '.']);
    matches!(
        stem.to_ascii_uppercase().as_str(),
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

fn hub_reserved_shiori_prefix(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b".shiori-")
}

fn canonicalize_lenient(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut current = absolute.as_path();
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match std::fs::canonicalize(current) {
            Ok(mut base) => {
                for component in suffix.iter().rev() {
                    base.push(component);
                }
                return base;
            }
            Err(_) => {
                let Some(name) = current.file_name() else {
                    return absolute;
                };
                suffix.push(name.to_os_string());
                let Some(parent) = current.parent() else {
                    return absolute;
                };
                current = parent;
            }
        }
    }
}

fn paths_overlap(left: &Path, right: &Path) -> bool {
    left == right || left.starts_with(right) || right.starts_with(left)
}

/// Validates the hub-owned package directory before planning or exporting so
/// path/symlink/overlap problems are reported before Core is called.
fn validate_hub_package_dir(
    package_dir_text: &str,
    source: &LibraryRecord,
    target: &LibraryRecord,
    require_absent: bool,
) -> Result<(), HubError> {
    let trimmed = package_dir_text.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 2048 || trimmed.contains('\0') {
        return Err(HubError::new("invalid_request", "package_dir is invalid")
            .with_detail("field", "package_dir")
            .with_detail("reason", "invalid_package_dir"));
    }
    let parsed = Path::new(trimmed);
    if !parsed.is_absolute() {
        return Err(
            HubError::new("invalid_request", "package_dir must be absolute")
                .with_detail("field", "package_dir")
                .with_detail("reason", "not_absolute"),
        );
    }
    let components: Vec<Component<'_>> = parsed.components().collect();
    if components.is_empty() || matches!(components.last(), Some(Component::RootDir)) {
        return Err(HubError::new(
            "invalid_request",
            "package_dir must not be a filesystem root",
        )
        .with_detail("field", "package_dir")
        .with_detail("reason", "invalid_package_dir"));
    }
    for component in &components {
        match component {
            Component::ParentDir | Component::CurDir => {
                return Err(HubError::new(
                    "invalid_request",
                    "package_dir must not contain . or ..",
                )
                .with_detail("field", "package_dir")
                .with_detail("reason", "invalid_package_dir"));
            }
            Component::Normal(part) => {
                let Some(text) = part.to_str() else {
                    return Err(
                        HubError::new("invalid_request", "package_dir is not portable")
                            .with_detail("field", "package_dir")
                            .with_detail("reason", "invalid_package_dir"),
                    );
                };
                if hub_portable_segment_invalid(text) || hub_reserved_shiori_prefix(text) {
                    return Err(HubError::new(
                        "invalid_request",
                        "package_dir is not portable or uses a reserved name",
                    )
                    .with_detail("field", "package_dir")
                    .with_detail("reason", "invalid_package_dir")
                    .with_detail("segment", text.to_string()));
                }
            }
            _ => {}
        }
    }
    let mut current = PathBuf::new();
    for (index, component) in components.iter().enumerate() {
        current.push(component.as_os_str());
        if matches!(component, Component::Prefix(_) | Component::RootDir) {
            continue;
        }
        let is_last = index + 1 == components.len();
        match std::fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(HubError::new(
                        "invalid_request",
                        "package_dir path contains a symbolic link",
                    )
                    .with_detail("field", "package_dir")
                    .with_detail("reason", "symlink_not_allowed"));
                }
                if is_last {
                    if require_absent {
                        return Err(HubError::new("conflict", "package_dir already exists")
                            .with_detail("reason", "package_dir_conflict")
                            .with_detail("package_dir", current.to_string_lossy().into_owned()));
                    }
                    if !meta.is_dir() {
                        return Err(HubError::new(
                            "invalid_request",
                            "package_dir must be a directory",
                        )
                        .with_detail("field", "package_dir")
                        .with_detail("reason", "not_directory"));
                    }
                } else if !meta.is_dir() {
                    return Err(HubError::new(
                        "invalid_request",
                        "package_dir parent path component is not a directory",
                    )
                    .with_detail("field", "package_dir")
                    .with_detail("reason", "parent_not_directory"));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if !is_last && current.to_string_lossy().chars().count() > 0 {
                    // Missing parents are created by the export step; deeper
                    // components cannot exist either, so stop symlink probing.
                    break;
                }
            }
            Err(_) => {
                return Err(
                    HubError::new("invalid_request", "package_dir could not be inspected")
                        .with_detail("field", "package_dir")
                        .with_detail("reason", "invalid_package_dir"),
                );
            }
        }
    }
    let candidate = canonicalize_lenient(parsed);
    let forbidden = [
        canonicalize_lenient(Path::new(&source.library_dir)),
        canonicalize_lenient(Path::new(&source.runtime_dir)),
        canonicalize_lenient(Path::new(&target.library_dir)),
        canonicalize_lenient(Path::new(&target.runtime_dir)),
    ];
    if forbidden.iter().any(|base| paths_overlap(&candidate, base)) {
        return Err(HubError::new(
            "invalid_request",
            "package_dir must be outside source and target library/runtime directories",
        )
        .with_detail("field", "package_dir")
        .with_detail("reason", "path_not_allowed"));
    }
    Ok(())
}

fn has_commit_evidence(record: &TransferRecord) -> bool {
    record.exported_at.is_some()
        || record.imported_at.is_some()
        || record.finalized_at.is_some()
        || record.package_digest.is_some()
        || !record.steps.is_empty()
        || record.last_error.is_some()
        || Path::new(&record.package_dir).is_dir()
}

fn target_import_receipt_matches(
    record: &TransferRecord,
    package_digest: Option<&str>,
    receipt: &TransferReceiptView,
) -> Result<(), HubError> {
    if receipt.peer_library_id != record.source.library_id || receipt.asset_id != record.asset_id {
        return Err(HubError::new(
            "conflict",
            "target import receipt does not match the transfer record",
        )
        .with_detail("reason", "receipt_mismatch")
        .with_detail("needs_review", true));
    }
    if let Some(digest) = package_digest
        && receipt.package_digest.as_deref() != Some(digest)
    {
        return Err(
            HubError::new("conflict", "target import receipt package digest differs")
                .with_detail("reason", "receipt_mismatch")
                .with_detail("needs_review", true),
        );
    }
    if receipt.state != "imported" {
        return Err(
            HubError::new("conflict", "target import receipt is not imported")
                .with_detail("reason", "receipt_mismatch")
                .with_detail("state", receipt.state.clone())
                .with_detail("needs_review", true),
        );
    }
    Ok(())
}

fn source_export_receipt_matches(
    record: &TransferRecord,
    package_digest: &str,
    receipt: &TransferReceiptView,
) -> Result<(), HubError> {
    if receipt.peer_library_id != record.target.library_id || receipt.asset_id != record.asset_id {
        return Err(HubError::new(
            "conflict",
            "source export receipt does not match the transfer record",
        )
        .with_detail("reason", "receipt_mismatch")
        .with_detail("needs_review", true));
    }
    if receipt.package_digest.as_deref() != Some(package_digest) {
        return Err(
            HubError::new("conflict", "source export receipt package digest differs")
                .with_detail("reason", "receipt_mismatch")
                .with_detail("needs_review", true),
        );
    }
    if !matches!(receipt.state.as_str(), "exported" | "finalized") {
        return Err(
            HubError::new("conflict", "source export receipt has an unexpected state")
                .with_detail("reason", "receipt_mismatch")
                .with_detail("state", receipt.state.clone())
                .with_detail("needs_review", true),
        );
    }
    Ok(())
}

fn asset_info_from_view(view: &AssetView) -> TransferAssetInfo {
    let file_count = view.version.file_refs.len() as u64;
    let total_size_bytes: u64 = view
        .version
        .file_refs
        .iter()
        .map(|file| file.size_bytes)
        .sum();
    TransferAssetInfo {
        asset_id: view.asset_id.clone(),
        asset_class: view.asset_class,
        lifecycle: view.lifecycle.status,
        current_version_id: Some(view.current_version_id.clone()),
        metadata_revision: view.metadata_revision,
        placement: view.placement.clone(),
        file_count,
        total_size_bytes,
        created_at: view.created_at.clone(),
        updated_at: view.updated_at.clone(),
    }
}

fn first_asset_from_get(response: AssetsGetResult) -> Result<AssetView, HubError> {
    let Some(item) = response.items.into_iter().next() else {
        return Err(HubError::from(shiori_api::ApiError::new(
            shiori_api::ErrorCode::NotFound,
            "resource not found",
        )));
    };
    if let Some(asset) = item.asset {
        return Ok(asset);
    }
    if let Some(error) = item.error {
        return Err(HubError::from(error));
    }
    Err(HubError::new("not_found", "resource not found"))
}

fn admin_asset_get(
    client: &mut ApiClient,
    record: &LibraryRecord,
    asset_id: &str,
) -> Result<AssetView, HubError> {
    let response: AssetsGetResult = client
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_id.to_string(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .map_err(|error| {
            core_client_error(&record.alias, &record.library_id, "assets.get", error)
        })?;
    first_asset_from_get(response)
}

fn fetch_transfer_status(
    record: &LibraryRecord,
    transfer_id: &str,
) -> Result<TransferStatusResult, HubError> {
    let mut client = connect_verified_admin(record)?;
    client
        .admin_transfer_status(&TransferStatusParams {
            transfer_id: transfer_id.to_string(),
        })
        .map_err(|error| {
            core_client_error(
                &record.alias,
                &record.library_id,
                "admin.transfer.status",
                error,
            )
        })
}

impl Hub {
    fn ensure_transfer_quota(
        &self,
        state: &HubState,
        total_size_bytes: u64,
    ) -> Result<(), HubError> {
        let quota = tenant_quota(state, &self.tenant_id);
        if let Some(limit) = quota.max_transfer_bytes
            && total_size_bytes > limit
        {
            return Err(HubError::new(
                "quota_exceeded",
                format!(
                    "transfer size {total_size_bytes} exceeds tenant max_transfer_bytes limit of {limit}"
                ),
            )
            .with_detail("quota", "max_transfer_bytes")
            .with_detail("limit", limit)
            .with_detail("actual", total_size_bytes)
            .with_detail("tenant_id", self.tenant_id.clone()));
        }
        Ok(())
    }

    fn missing_transfer_size_error(&self, transfer_id: &str) -> HubError {
        HubError::new("conflict", "transfer record is missing total_size_bytes")
            .with_detail("reason", "missing_total_size_bytes")
            .with_detail("transfer_id", transfer_id.to_string())
    }

    fn ensure_transfer_quota_for_record(
        &self,
        state: &HubState,
        record: &TransferRecord,
    ) -> Result<(), HubError> {
        let Some(total_size_bytes) = record.total_size_bytes else {
            return Err(self.missing_transfer_size_error(&record.transfer_id));
        };
        self.ensure_transfer_quota(state, total_size_bytes)
    }

    fn resolve_transfer_size(
        &self,
        state: &HubState,
        record: &TransferRecord,
    ) -> Result<u64, HubError> {
        if let Some(total_size_bytes) = record.total_size_bytes {
            return Ok(total_size_bytes);
        }
        // Older records may predate the size field; recompute from the source
        // asset instead of treating a missing value as zero bytes.
        let source =
            resolve_library_for_tenant(state, &record.source.library_id, &self.tenant_id)?.clone();
        let mut client = connect_verified_admin(&source)?;
        let asset = admin_asset_get(&mut client, &source, &record.asset_id)?;
        let total = asset
            .version
            .file_refs
            .iter()
            .map(|file| file.size_bytes)
            .sum();
        Ok(total)
    }

    fn recheck_transfer_quota_by_id(&self, transfer_id: &str) -> Result<(), HubError> {
        let state = self.load_state()?;
        let tenant = self.tenant_id.clone();
        let record = state
            .transfers
            .iter()
            .find(|record| {
                record.transfer_id == transfer_id && record.tenant_id_or_default() == tenant
            })
            .cloned()
            .ok_or_else(|| {
                HubError::new(
                    "not_found",
                    format!("transfer `{transfer_id}` was not found"),
                )
                .with_detail("reason", "transfer_not_found")
            })?;
        let total_size_bytes = self.resolve_transfer_size(&state, &record)?;
        self.ensure_transfer_quota(&state, total_size_bytes)?;
        let transfer_id_owned = transfer_id.to_string();
        self.update_state(|state| {
            let Some(record) = state.transfers.iter_mut().find(|record| {
                record.transfer_id == transfer_id_owned && record.tenant_id_or_default() == tenant
            }) else {
                return Err(HubError::new(
                    "not_found",
                    format!("transfer `{transfer_id_owned}` was not found"),
                )
                .with_detail("reason", "transfer_not_found"));
            };
            if record.total_size_bytes.is_none() {
                record.total_size_bytes = Some(total_size_bytes);
                record.updated_at = now_rfc3339();
            }
            let size = record
                .total_size_bytes
                .ok_or_else(|| self.missing_transfer_size_error(&transfer_id_owned))?;
            self.ensure_transfer_quota(state, size)
        })
    }

    fn build_plan(
        &self,
        params: &TransferPlanParams,
    ) -> Result<(TransferPlanResult, TransferRecord), HubError> {
        let state = self.load_state()?;
        let tenant = self.tenant_id.clone();
        let source = resolve_library_for_tenant(&state, &params.source, &tenant)?.clone();
        let target = resolve_library_for_tenant(&state, &params.target, &tenant)?.clone();
        if same_library(&source, &target) {
            return Err(
                HubError::new("conflict", "source and target libraries must be different")
                    .with_detail("reason", "same_library"),
            );
        }
        let asset_id = params.asset_id.trim();
        if asset_id.is_empty() {
            return Err(
                HubError::new("invalid_request", "asset_id must not be empty")
                    .with_detail("field", "asset_id")
                    .with_detail("reason", "invalid_value"),
            );
        }
        let mut source_data = open_data_session(&source, &state.principal)?;
        let asset = source_data
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: asset_id.to_string(),
                    version_id: None,
                }],
                include_suggestions: None,
            })
            .map_err(|error| {
                core_client_error(&source.alias, &source.library_id, "assets.get", error)
            })
            .and_then(first_asset_from_get)?;
        if asset.lifecycle.status != LifecycleState::Active {
            return Err(
                HubError::new("conflict", "only active assets can be transferred")
                    .with_detail("reason", "asset_not_active")
                    .with_detail("lifecycle", json!(asset.lifecycle.status))
                    .with_detail("asset_id", asset_id.to_string()),
            );
        }
        let mut source_admin = connect_verified_admin(&source)?;
        let source_preflight = source_admin
            .admin_transfer_preflight(&TransferPreflightParams {
                asset_id: asset_id.to_string(),
                target_library_id: Some(target.library_id.clone()),
                target_placement: None,
            })
            .map_err(|error| {
                core_client_error(
                    &source.alias,
                    &source.library_id,
                    "admin.transfer.preflight",
                    error,
                )
            })?;
        let planned_placement = params
            .placement_override
            .clone()
            .unwrap_or_else(|| asset.placement.clone());
        let mut target_admin = connect_verified_admin(&target)?;
        let target_preflight = target_admin
            .admin_transfer_preflight(&TransferPreflightParams {
                asset_id: asset_id.to_string(),
                target_library_id: None,
                target_placement: Some(planned_placement.clone()),
            })
            .map_err(|error| {
                core_client_error(
                    &target.alias,
                    &target.library_id,
                    "admin.transfer.preflight",
                    error,
                )
            })?;
        let mut blockers = source_preflight.blockers.clone();
        for blocker in &target_preflight.blockers {
            if !blockers
                .iter()
                .any(|existing| existing.code == blocker.code)
            {
                blockers.push(blocker.clone());
            }
        }
        let transfer_id = uuid::Uuid::new_v4().to_string();
        let package_dir = package_dir_for(&self.hub_dir, &transfer_id);
        if let Err(error) = validate_hub_package_dir(&package_dir, &source, &target, true) {
            let code = if error.code == "conflict" {
                "package_dir_conflict"
            } else {
                "package_dir_invalid"
            };
            blockers.push(TransferBlocker {
                code: code.to_string(),
                message: error.message.clone(),
                details: Some(error.details.clone()),
            });
        }
        let ready =
            source_preflight.can_export && target_preflight.can_import && blockers.is_empty();
        let created_at = now_rfc3339();
        let source_version_id = asset.current_version_id.clone();
        let file_count = source_preflight
            .asset
            .as_ref()
            .map(|info| info.file_count)
            .unwrap_or(asset.version.file_refs.len() as u64);
        let total_size_bytes = source_preflight
            .asset
            .as_ref()
            .map(|info| info.total_size_bytes)
            .unwrap_or_else(|| asset.version.file_refs.iter().map(|f| f.size_bytes).sum());
        self.ensure_transfer_quota(&state, total_size_bytes)?;
        let plan = TransferPlanResult {
            transfer_id: transfer_id.clone(),
            package_dir: package_dir.clone(),
            source: LibraryRef::from(&source),
            target: LibraryRef::from(&target),
            asset_id: asset_id.to_string(),
            asset_class: asset.asset_class,
            source_version_id: source_version_id.clone(),
            metadata_revision: asset.metadata_revision,
            placement: planned_placement.clone(),
            placement_override: params.placement_override.clone(),
            file_count,
            total_size_bytes,
            ready,
            blockers: blockers.clone(),
            steps: vec![
                "export".to_string(),
                "import".to_string(),
                "finalize".to_string(),
            ],
            created_at: created_at.clone(),
        };
        let record = TransferRecord {
            transfer_id,
            tenant_id: tenant,
            source: LibraryRef::from(&source),
            target: LibraryRef::from(&target),
            asset_id: asset_id.to_string(),
            asset_class: Some(asset.asset_class),
            expected_version_id: Some(source_version_id.clone()),
            expected_metadata_revision: Some(asset.metadata_revision),
            source_placement: Some(asset.placement.path.clone()),
            target_placement: Some(planned_placement.path.clone()),
            placement_override: params.placement_override.as_ref().map(|p| p.path.clone()),
            package_dir,
            package_digest: None,
            source_version_id: Some(source_version_id),
            metadata_revision: Some(asset.metadata_revision),
            file_count: Some(file_count),
            total_size_bytes: Some(total_size_bytes),
            imported_placement: None,
            version_ids: Vec::new(),
            current_version_id: None,
            state: "planned".to_string(),
            ready,
            blockers,
            steps: Vec::new(),
            last_error: None,
            already_exported: false,
            already_imported: false,
            already_finalized: false,
            created_at,
            updated_at: now_rfc3339(),
            exported_at: None,
            imported_at: None,
            finalized_at: None,
        };
        Ok((plan, record))
    }

    pub fn transfer_plan(
        &self,
        params: TransferPlanParams,
    ) -> Result<TransferPlanResult, HubError> {
        let (plan, record) = self.build_plan(&params)?;
        let record_copy = record.clone();
        let tenant = self.tenant_id.clone();
        self.update_state(|state| {
            self.ensure_transfer_quota_for_record(state, &record)?;
            state.transfers.push(record);
            push_audit_for_tenant(
                state,
                &tenant,
                "transfer.plan",
                json!({
                    "transfer_id": record_copy.transfer_id,
                    "asset_id": record_copy.asset_id,
                    "source": record_copy.source,
                    "target": record_copy.target,
                    "ready": record_copy.ready,
                    "blockers": record_copy.blockers,
                }),
            );
            Ok(())
        })?;
        Ok(plan)
    }

    pub fn transfer_commit(
        &self,
        params: TransferCommitParams,
    ) -> Result<TransferCommitResult, HubError> {
        let stop_after = validate_stop_after(params.stop_after.as_deref())?;
        let tenant = self.tenant_id.clone();
        let transfer_id = match &params.transfer_id {
            Some(raw) => {
                let transfer_id = validate_transfer_id_text(raw)?;
                let state = self.load_state()?;
                let record = state
                    .transfers
                    .iter()
                    .find(|record| {
                        record.transfer_id == transfer_id && record.tenant_id_or_default() == tenant
                    })
                    .ok_or_else(|| {
                        HubError::new(
                            "not_found",
                            format!("transfer `{transfer_id}` was not found"),
                        )
                        .with_detail("reason", "transfer_not_found")
                        .with_detail("transfer_id", transfer_id.clone())
                    })?;
                if let Some(source) = &params.source {
                    let selected = resolve_library_for_tenant(&state, source, &tenant)?;
                    if selected.library_id != record.source.library_id {
                        return Err(HubError::new(
                            "conflict",
                            "source library differs from the stored plan",
                        )
                        .with_detail("reason", "plan_mismatch"));
                    }
                }
                if let Some(target) = &params.target {
                    let selected = resolve_library_for_tenant(&state, target, &tenant)?;
                    if selected.library_id != record.target.library_id {
                        return Err(HubError::new(
                            "conflict",
                            "target library differs from the stored plan",
                        )
                        .with_detail("reason", "plan_mismatch"));
                    }
                }
                if let Some(asset_id) = &params.asset_id
                    && asset_id != &record.asset_id
                {
                    return Err(
                        HubError::new("conflict", "asset_id differs from the stored plan")
                            .with_detail("reason", "plan_mismatch"),
                    );
                }
                transfer_id
            }
            None => {
                let Some(source) = params.source.clone() else {
                    return Err(HubError::new(
                        "invalid_request",
                        "either transfer_id or source/target/asset_id is required",
                    )
                    .with_detail("field", "source"));
                };
                let Some(target) = params.target.clone() else {
                    return Err(HubError::new(
                        "invalid_request",
                        "either transfer_id or source/target/asset_id is required",
                    )
                    .with_detail("field", "target"));
                };
                let Some(asset_id) = params.asset_id.clone() else {
                    return Err(HubError::new(
                        "invalid_request",
                        "either transfer_id or source/target/asset_id is required",
                    )
                    .with_detail("field", "asset_id"));
                };
                let (plan, record) = self.build_plan(&TransferPlanParams {
                    source,
                    target,
                    asset_id,
                    placement_override: params.placement_override.clone(),
                })?;
                if !plan.ready {
                    let record_copy = record.clone();
                    let tenant = self.tenant_id.clone();
                    self.update_state(|state| {
                        self.ensure_transfer_quota_for_record(state, &record)?;
                        state.transfers.push(record);
                        push_audit_for_tenant(
                            state,
                            &tenant,
                            "transfer.plan",
                            json!({
                                "transfer_id": record_copy.transfer_id,
                                "asset_id": record_copy.asset_id,
                                "ready": false,
                                "blockers": record_copy.blockers,
                            }),
                        );
                        Ok(())
                    })?;
                    return Err(HubError::new(
                        "conflict",
                        "transfer plan has unresolved conflicts",
                    )
                    .with_detail("reason", "plan_blocked")
                    .with_detail("transfer_id", record_copy.transfer_id)
                    .with_detail("blockers", json!(record_copy.blockers)));
                }
                let record_copy = record.clone();
                let tenant = self.tenant_id.clone();
                self.update_state(|state| {
                    self.ensure_transfer_quota_for_record(state, &record)?;
                    state.transfers.push(record);
                    push_audit_for_tenant(
                        state,
                        &tenant,
                        "transfer.plan",
                        json!({
                            "transfer_id": record_copy.transfer_id,
                            "asset_id": record_copy.asset_id,
                            "ready": true,
                        }),
                    );
                    Ok(())
                })?;
                plan.transfer_id
            }
        };
        self.recheck_transfer_quota_by_id(&transfer_id)?;
        self.execute_transfer(&transfer_id, stop_after.as_deref())
    }

    fn update_record(
        &self,
        transfer_id: &str,
        audit_op: Option<&str>,
        update: impl FnOnce(&mut TransferRecord),
    ) -> Result<TransferRecord, HubError> {
        let tenant = self.tenant_id.clone();
        self.update_state(|state| {
            let Some(index) = state.transfers.iter().position(|record| {
                record.transfer_id == transfer_id && record.tenant_id_or_default() == tenant
            }) else {
                return Err(HubError::new(
                    "not_found",
                    format!("transfer `{transfer_id}` was not found"),
                )
                .with_detail("reason", "transfer_not_found"));
            };
            update(&mut state.transfers[index]);
            if audit_op.is_some() {
                let total_size_bytes = state.transfers[index].total_size_bytes;
                match total_size_bytes {
                    Some(total_size_bytes) => {
                        self.ensure_transfer_quota(state, total_size_bytes)?;
                    }
                    None => {
                        return Err(self.missing_transfer_size_error(transfer_id));
                    }
                }
            }
            state.transfers[index].updated_at = now_rfc3339();
            let snapshot = state.transfers[index].clone();
            if let Some(op) = audit_op {
                push_audit_for_tenant(
                    state,
                    &tenant,
                    op,
                    json!({
                        "transfer_id": snapshot.transfer_id,
                        "asset_id": snapshot.asset_id,
                        "state": snapshot.state,
                    }),
                );
            }
            Ok(snapshot)
        })
    }

    fn record_step_failure(
        &self,
        transfer_id: &str,
        step: &str,
        error: &HubError,
    ) -> Result<(), HubError> {
        let now = now_rfc3339();
        let error_value = json!({
            "step": step,
            "at": now,
            "code": error.code,
            "message": error.message,
            "details": error.details,
        });
        self.update_record(transfer_id, None, |record| {
            record.steps.push(TransferStep {
                step: step.to_string(),
                status: "failed".to_string(),
                at: now.clone(),
                message: Some(error.message.clone()),
                detail: Some(error.to_value()),
            });
            record.last_error = Some(error_value);
        })?;
        Ok(())
    }

    fn record_step_success<T: Serialize>(
        &self,
        transfer_id: &str,
        step: &str,
        value: &T,
        update: impl FnOnce(&mut TransferRecord),
    ) -> Result<TransferRecord, HubError> {
        let now = now_rfc3339();
        let detail = serde_json::to_value(value)
            .map_err(|error| HubError::new("serialization_error", error.to_string()))?;
        self.update_record(transfer_id, Some(&format!("transfer.{step}")), |record| {
            update(record);
            record.last_error = None;
            record.steps.push(TransferStep {
                step: step.to_string(),
                status: "succeeded".to_string(),
                at: now.clone(),
                message: None,
                detail: Some(detail),
            });
        })
    }

    fn check_source_for_step(
        &self,
        state: &HubState,
        record: &TransferRecord,
        context: &str,
    ) -> Result<(), HubError> {
        let source = resolve_library_for_tenant(state, &record.source.library_id, &self.tenant_id)?;
        let mut client = open_data_session(source, &state.principal)?;
        let response: AssetsGetResult = client
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: record.asset_id.clone(),
                    version_id: None,
                }],
                include_suggestions: None,
            })
            .map_err(|error| {
                core_client_error(&source.alias, &source.library_id, "assets.get", error)
            })?;
        let asset = first_asset_from_get(response).map_err(|error| {
            error
                .with_detail("library_alias", source.alias.clone())
                .with_detail("library_id", source.library_id.clone())
                .with_detail("context", "assets.get")
        })?;
        if asset.lifecycle.status != LifecycleState::Active {
            return Err(
                HubError::new("conflict", "only active assets can be transferred")
                    .with_detail("reason", "asset_not_active")
                    .with_detail("lifecycle", json!(asset.lifecycle.status))
                    .with_detail("asset_id", record.asset_id.clone()),
            );
        }
        if let Some(expected_version) = &record.expected_version_id
            && asset.current_version_id != *expected_version
        {
            return Err(HubError::new(
                "conflict",
                "source asset changed after the transfer was planned",
            )
            .with_detail("reason", "source_changed")
            .with_detail(
                "expected",
                json!({
                    "source_version_id": expected_version,
                    "metadata_revision": record.expected_metadata_revision,
                }),
            )
            .with_detail(
                "current",
                json!({
                    "source_version_id": asset.current_version_id,
                    "metadata_revision": asset.metadata_revision,
                }),
            ));
        }
        if let Some(expected_revision) = record.expected_metadata_revision
            && asset.metadata_revision != expected_revision
        {
            return Err(HubError::new(
                "conflict",
                "source asset changed after the transfer was planned",
            )
            .with_detail("reason", "source_changed")
            .with_detail(
                "expected",
                json!({
                    "source_version_id": record.expected_version_id,
                    "metadata_revision": expected_revision,
                }),
            )
            .with_detail(
                "current",
                json!({
                    "source_version_id": asset.current_version_id,
                    "metadata_revision": asset.metadata_revision,
                }),
            ));
        }
        let _ = context;
        Ok(())
    }

    fn verify_finalize_receipts(
        &self,
        state: &HubState,
        record: &TransferRecord,
    ) -> Result<(TransferReceiptView, TransferReceiptView), HubError> {
        let Some(package_digest) = record.package_digest.as_deref() else {
            return Err(HubError::new(
                "conflict",
                "cannot finalize a transfer without an exported package digest",
            )
            .with_detail("reason", "missing_package_digest"));
        };
        let source =
            resolve_library_for_tenant(state, &record.source.library_id, &self.tenant_id)?.clone();
        let target =
            resolve_library_for_tenant(state, &record.target.library_id, &self.tenant_id)?.clone();
        let source_status = fetch_transfer_status(&source, &record.transfer_id)?;
        let target_status = fetch_transfer_status(&target, &record.transfer_id)?;
        let source_receipt = source_status.export.ok_or_else(|| {
            HubError::new("conflict", "source export receipt is missing")
                .with_detail("reason", "source_receipt_missing")
                .with_detail("needs_review", true)
                .with_detail("transfer_id", record.transfer_id.clone())
        })?;
        source_export_receipt_matches(record, package_digest, &source_receipt)?;
        let target_receipt = target_status.import.ok_or_else(|| {
            HubError::new("conflict", "target import receipt is missing")
                .with_detail("reason", "target_receipt_missing")
                .with_detail("needs_review", true)
                .with_detail("transfer_id", record.transfer_id.clone())
        })?;
        target_import_receipt_matches(record, Some(package_digest), &target_receipt)?;
        Ok((source_receipt, target_receipt))
    }

    fn execute_export_step(&self, transfer_id: &str) -> Result<TransferRecord, HubError> {
        let state = self.load_state()?;
        let record = state
            .transfers
            .iter()
            .find(|record| {
                record.transfer_id == transfer_id && record.tenant_id_or_default() == self.tenant_id
            })
            .cloned()
            .ok_or_else(|| HubError::new("not_found", "transfer not found"))?;
        self.ensure_transfer_quota_for_record(&state, &record)?;
        let source =
            resolve_library_for_tenant(&state, &record.source.library_id, &self.tenant_id)?.clone();
        let target =
            resolve_library_for_tenant(&state, &record.target.library_id, &self.tenant_id)?.clone();
        if let Err(error) = self.check_source_for_step(&state, &record, "export") {
            self.record_step_failure(transfer_id, "export", &error)?;
            return Err(error);
        }
        if let Err(error) = validate_hub_package_dir(&record.package_dir, &source, &target, false) {
            self.record_step_failure(transfer_id, "export", &error)?;
            return Err(error);
        }
        if let Some(parent) = Path::new(&record.package_dir).parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                HubError::new(
                    "io_error",
                    format!(
                        "failed to create package parent {}: {error}",
                        parent.display()
                    ),
                )
            })?;
        }
        let mut client = match connect_verified_admin(&source) {
            Ok(client) => client,
            Err(error) => {
                self.record_step_failure(transfer_id, "export", &error)?;
                return Err(error);
            }
        };
        let result = client
            .admin_transfer_export(
                &TransferExportParams {
                    transfer_id: transfer_id.to_string(),
                    asset_id: record.asset_id.clone(),
                    target_library_id: record.target.library_id.clone(),
                    package_dir: record.package_dir.clone(),
                },
                None,
            )
            .map_err(|error| {
                core_client_error(
                    &source.alias,
                    &source.library_id,
                    "admin.transfer.export",
                    error,
                )
            });
        let result: TransferExportResult = match result {
            Ok(value) => value,
            Err(error) => {
                self.record_step_failure(transfer_id, "export", &error)?;
                return Err(error);
            }
        };
        let now = now_rfc3339();
        self.record_step_success(transfer_id, "export", &result, |record| {
            record.package_digest = Some(result.package_digest.clone());
            record.source_version_id = Some(result.source_version_id.clone());
            record.expected_version_id = Some(result.source_version_id.clone());
            record.metadata_revision = Some(result.metadata_revision);
            record.expected_metadata_revision = Some(result.metadata_revision);
            record.file_count = Some(result.file_count);
            record.total_size_bytes = Some(result.total_size_bytes);
            record.version_ids = result.version_ids.clone();
            record.already_exported = result.already_exported;
            record.exported_at = Some(now.clone());
            record.state = "exported".to_string();
        })
    }

    fn execute_import_step(&self, transfer_id: &str) -> Result<TransferRecord, HubError> {
        let state = self.load_state()?;
        let record = state
            .transfers
            .iter()
            .find(|record| {
                record.transfer_id == transfer_id && record.tenant_id_or_default() == self.tenant_id
            })
            .cloned()
            .ok_or_else(|| HubError::new("not_found", "transfer not found"))?;
        self.ensure_transfer_quota_for_record(&state, &record)?;
        let target =
            resolve_library_for_tenant(&state, &record.target.library_id, &self.tenant_id)?.clone();
        let placement_override = record
            .placement_override
            .as_ref()
            .map(|path| Placement { path: path.clone() });
        let mut client = match connect_verified_admin(&target) {
            Ok(client) => client,
            Err(error) => {
                self.record_step_failure(transfer_id, "import", &error)?;
                return Err(error);
            }
        };
        let result = client
            .admin_transfer_import(
                &TransferImportParams {
                    transfer_id: transfer_id.to_string(),
                    source_library_id: record.source.library_id.clone(),
                    package_dir: record.package_dir.clone(),
                    placement_override,
                },
                None,
            )
            .map_err(|error| {
                core_client_error(
                    &target.alias,
                    &target.library_id,
                    "admin.transfer.import",
                    error,
                )
            });
        let result: TransferImportResult = match result {
            Ok(value) => value,
            Err(error) => {
                self.record_step_failure(transfer_id, "import", &error)?;
                return Err(error);
            }
        };
        let now = now_rfc3339();
        self.record_step_success(transfer_id, "import", &result, |record| {
            record.package_digest = Some(result.package_digest.clone());
            record.imported_placement = Some(result.placement.path.clone());
            record.version_ids = result.version_ids.clone();
            record.current_version_id = Some(result.current_version_id.clone());
            record.already_imported = result.already_imported;
            record.imported_at = Some(now.clone());
            record.state = "imported".to_string();
        })
    }

    fn execute_finalize_step(&self, transfer_id: &str) -> Result<TransferRecord, HubError> {
        let state = self.load_state()?;
        let record = state
            .transfers
            .iter()
            .find(|record| {
                record.transfer_id == transfer_id && record.tenant_id_or_default() == self.tenant_id
            })
            .cloned()
            .ok_or_else(|| HubError::new("not_found", "transfer not found"))?;
        self.ensure_transfer_quota_for_record(&state, &record)?;
        let Some(package_digest) = record.package_digest.clone() else {
            return Err(HubError::new(
                "conflict",
                "cannot finalize a transfer without an exported package digest",
            )
            .with_detail("reason", "missing_package_digest"));
        };
        let source =
            resolve_library_for_tenant(&state, &record.source.library_id, &self.tenant_id)?.clone();
        let (source_receipt, _target_receipt) = match self.verify_finalize_receipts(&state, &record)
        {
            Ok(receipts) => receipts,
            Err(error) => {
                self.record_step_failure(transfer_id, "finalize", &error)?;
                return Err(error);
            }
        };
        if source_receipt.state != "finalized"
            && let Err(error) = self.check_source_for_step(&state, &record, "finalize")
        {
            self.record_step_failure(transfer_id, "finalize", &error)?;
            return Err(error);
        }
        let mut client = match connect_verified_admin(&source) {
            Ok(client) => client,
            Err(error) => {
                self.record_step_failure(transfer_id, "finalize", &error)?;
                return Err(error);
            }
        };
        let result = client
            .admin_transfer_finalize(
                &TransferFinalizeParams {
                    transfer_id: transfer_id.to_string(),
                    target_library_id: record.target.library_id.clone(),
                    package_digest,
                },
                None,
            )
            .map_err(|error| {
                core_client_error(
                    &source.alias,
                    &source.library_id,
                    "admin.transfer.finalize",
                    error,
                )
            });
        let result: TransferFinalizeResult = match result {
            Ok(value) => value,
            Err(error) => {
                self.record_step_failure(transfer_id, "finalize", &error)?;
                return Err(error);
            }
        };
        let now = now_rfc3339();
        self.record_step_success(transfer_id, "finalize", &result, |record| {
            record.already_finalized = result.already_finalized;
            record.finalized_at = Some(now.clone());
            record.state = "completed".to_string();
        })
    }

    fn execute_transfer(
        &self,
        transfer_id: &str,
        stop_after: Option<&str>,
    ) -> Result<TransferStatusView, HubError> {
        let mut record = self
            .load_state()?
            .transfers
            .into_iter()
            .find(|record| {
                record.transfer_id == transfer_id && record.tenant_id_or_default() == self.tenant_id
            })
            .ok_or_else(|| {
                HubError::new("not_found", "transfer not found")
                    .with_detail("reason", "transfer_not_found")
            })?;
        if !record.ready && record.exported_at.is_none() && record.state == "planned" {
            return Err(HubError::new("conflict", "transfer plan is not ready")
                .with_detail("reason", "plan_blocked")
                .with_detail("blockers", json!(record.blockers.clone())));
        }
        let needs_export = record.exported_at.is_none()
            || record.package_digest.is_none()
            || (record.imported_at.is_none() && !Path::new(&record.package_dir).is_dir());
        if needs_export {
            record = self.execute_export_step(transfer_id)?;
            if stop_after == Some("export") {
                return self.transfer_status(transfer_id);
            }
        }
        if record.imported_at.is_none() {
            record = self.execute_import_step(transfer_id)?;
            if stop_after == Some("import") {
                return self.transfer_status(transfer_id);
            }
        }
        if record.finalized_at.is_none() {
            record = self.execute_finalize_step(transfer_id)?;
        }
        let _ = record;
        self.transfer_status(transfer_id)
    }

    pub fn transfer_status(&self, transfer_id: &str) -> Result<TransferStatusView, HubError> {
        let transfer_id = validate_transfer_id_text(transfer_id)?;
        let state = self.load_state()?;
        let record = state
            .transfers
            .iter()
            .find(|record| {
                record.transfer_id == transfer_id && record.tenant_id_or_default() == self.tenant_id
            })
            .cloned()
            .ok_or_else(|| {
                HubError::new(
                    "not_found",
                    format!("transfer `{transfer_id}` was not found"),
                )
                .with_detail("reason", "transfer_not_found")
            })?;
        let view = build_status_view(&state, &self.tenant_id, record);
        Ok(view)
    }

    pub fn transfer_list(&self) -> Result<TransferListResult, HubError> {
        let state = self.load_state()?;
        let tenant = self.tenant_id.clone();
        let mut transfers: Vec<TransferRecord> = state
            .transfers
            .into_iter()
            .filter(|record| record.tenant_id_or_default() == tenant)
            .collect();
        transfers.sort_by(|left, right| {
            right
                .created_at
                .cmp(&left.created_at)
                .then(right.transfer_id.cmp(&left.transfer_id))
        });
        Ok(TransferListResult { transfers })
    }

    fn resume_one(&self, transfer_id: &str) -> Result<TransferStatusView, HubError> {
        let state = self.load_state()?;
        let record = state
            .transfers
            .iter()
            .find(|record| {
                record.transfer_id == transfer_id && record.tenant_id_or_default() == self.tenant_id
            })
            .cloned()
            .ok_or_else(|| {
                HubError::new(
                    "not_found",
                    format!("transfer `{transfer_id}` was not found"),
                )
                .with_detail("reason", "transfer_not_found")
            })?;
        self.recheck_transfer_quota_by_id(transfer_id)?;
        // A stored plan has no side effects until commit starts. Never export a
        // pure plan or a blocked plan from resume; blocked plans report their
        // blockers, pure plans are a no-op.
        if record.state == "planned"
            && !record.ready
            && record.exported_at.is_none()
            && record.package_digest.is_none()
        {
            return Err(HubError::new("conflict", "transfer plan is not ready")
                .with_detail("reason", "plan_blocked")
                .with_detail("blockers", json!(record.blockers.clone())));
        }
        if record.state == "planned" && !has_commit_evidence(&record) {
            return self.transfer_status(transfer_id);
        }
        let source =
            resolve_library_for_tenant(&state, &record.source.library_id, &self.tenant_id)?.clone();
        let target =
            resolve_library_for_tenant(&state, &record.target.library_id, &self.tenant_id)?.clone();
        let source_receipt = fetch_transfer_status(&source, transfer_id)
            .ok()
            .and_then(|status| status.export);
        let target_receipt = fetch_transfer_status(&target, transfer_id)
            .ok()
            .and_then(|status| status.import);

        // Reconcile hub progress from Core receipts before touching anything.
        let mut sync_changed = false;
        let mut updated = record.clone();
        if let Some(receipt) = &source_receipt {
            if receipt.peer_library_id != record.target.library_id
                || receipt.asset_id != record.asset_id
            {
                return Err(HubError::new(
                    "conflict",
                    "source export receipt does not match the transfer record",
                )
                .with_detail("reason", "receipt_mismatch"));
            }
            if let Some(digest) = &updated.package_digest
                && receipt.package_digest.as_ref() != Some(digest)
            {
                return Err(HubError::new(
                    "conflict",
                    "source export receipt package digest differs",
                )
                .with_detail("reason", "receipt_mismatch"));
            }
            if updated.package_digest.is_none() && receipt.package_digest.is_some() {
                updated.package_digest = receipt.package_digest.clone();
                sync_changed = true;
            }
            if updated.source_version_id.is_none() && receipt.source_version_id.is_some() {
                updated.source_version_id = receipt.source_version_id.clone();
                sync_changed = true;
            }
            if updated.metadata_revision.is_none() && receipt.metadata_revision.is_some() {
                updated.metadata_revision = receipt.metadata_revision;
                sync_changed = true;
            }
            if updated.exported_at.is_none() {
                updated.exported_at = Some(receipt.updated_at.clone());
                if updated.state == "planned" {
                    updated.state = "exported".to_string();
                }
                sync_changed = true;
            }
            if receipt.state == "finalized" {
                // A finalized source receipt does not prove the target has a
                // copy: only mark the transfer completed when both ends are
                // online and the target import receipt matches.
                let target_verified = target_receipt.as_ref().is_some_and(|target_receipt| {
                    target_import_receipt_matches(
                        &updated,
                        updated.package_digest.as_deref(),
                        target_receipt,
                    )
                    .is_ok()
                });
                if target_verified {
                    if updated.finalized_at.is_none() {
                        updated.finalized_at = receipt
                            .detail
                            .get("finalized_at")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .or_else(|| Some(receipt.updated_at.clone()));
                        sync_changed = true;
                    }
                    if updated.state != "completed" {
                        updated.state = "completed".to_string();
                        updated.already_finalized = true;
                        sync_changed = true;
                    }
                }
            }
        }
        if let Some(receipt) = &target_receipt {
            if receipt.peer_library_id != record.source.library_id
                || receipt.asset_id != record.asset_id
            {
                return Err(HubError::new(
                    "conflict",
                    "target import receipt does not match the transfer record",
                )
                .with_detail("reason", "receipt_mismatch"));
            }
            if let Some(digest) = &updated.package_digest
                && receipt.package_digest.as_ref() != Some(digest)
            {
                return Err(HubError::new(
                    "conflict",
                    "target import receipt package digest differs",
                )
                .with_detail("reason", "receipt_mismatch"));
            }
            if updated.package_digest.is_none() && receipt.package_digest.is_some() {
                updated.package_digest = receipt.package_digest.clone();
                sync_changed = true;
            }
            if updated.imported_at.is_none() {
                updated.imported_at = receipt
                    .detail
                    .get("imported_at")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| Some(receipt.updated_at.clone()));
                sync_changed = true;
            }
            if let Some(placement) = receipt.detail.get("placement")
                && let Some(path) = placement.get("path").and_then(Value::as_str)
                && updated.imported_placement.as_deref() != Some(path)
            {
                updated.imported_placement = Some(path.to_string());
                sync_changed = true;
            }
            if let Some(version_ids) = receipt.detail.get("version_ids").and_then(Value::as_array) {
                let values: Vec<String> = version_ids
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect();
                if !values.is_empty() && updated.version_ids != values {
                    updated.version_ids = values;
                    sync_changed = true;
                }
            }
            if let Some(current) = receipt
                .detail
                .get("current_version_id")
                .and_then(Value::as_str)
                && updated.current_version_id.as_deref() != Some(current)
            {
                updated.current_version_id = Some(current.to_string());
                sync_changed = true;
            }
            if updated.state == "planned" || updated.state == "exported" {
                updated.state = "imported".to_string();
                updated.already_imported = true;
                sync_changed = true;
            }
        }
        if sync_changed {
            let synced = updated.clone();
            self.update_record(transfer_id, Some("transfer.resume_sync"), |record| {
                *record = synced;
            })?;
        }

        let state = self.load_state()?;
        let current = state
            .transfers
            .iter()
            .find(|record| record.transfer_id == transfer_id)
            .cloned()
            .ok_or_else(|| HubError::new("not_found", "transfer not found"))?;

        let package_missing = !Path::new(&current.package_dir).is_dir();
        let need_export = current.finalized_at.is_none()
            && (current.exported_at.is_none()
                || current.package_digest.is_none()
                || (current.imported_at.is_none() && package_missing));
        if need_export {
            let result = self.execute_export_step(transfer_id)?;
            if result.state == "completed" {
                return self.transfer_status(transfer_id);
            }
        }
        let state = self.load_state()?;
        let current = state
            .transfers
            .iter()
            .find(|record| record.transfer_id == transfer_id)
            .cloned()
            .ok_or_else(|| HubError::new("not_found", "transfer not found"))?;
        if current.imported_at.is_none() {
            let _ = self.execute_import_step(transfer_id)?;
        }
        let state = self.load_state()?;
        let current = state
            .transfers
            .iter()
            .find(|record| record.transfer_id == transfer_id)
            .cloned()
            .ok_or_else(|| HubError::new("not_found", "transfer not found"))?;
        if current.finalized_at.is_none() {
            let _ = self.execute_finalize_step(transfer_id)?;
        }
        self.transfer_status(transfer_id)
    }

    pub fn transfer_resume_one(&self, transfer_id: &str) -> Result<TransferStatusView, HubError> {
        let transfer_id = validate_transfer_id_text(transfer_id)?;
        self.resume_one(&transfer_id)
    }

    pub fn transfer_resume_all(&self) -> Result<TransferResumeResult, HubError> {
        let state = self.load_state()?;
        let tenant = self.tenant_id.clone();
        let mut ids: Vec<String> = state
            .transfers
            .iter()
            .filter(|record| {
                record.tenant_id_or_default() == tenant
                    && record.state != "completed"
                    && !(record.state == "planned" && !has_commit_evidence(record))
            })
            .map(|record| record.transfer_id.clone())
            .collect();
        ids.sort();
        let mut items = Vec::new();
        for transfer_id in ids {
            match self.resume_one(&transfer_id) {
                Ok(result) => items.push(TransferResumeItem {
                    transfer_id,
                    result: Some(result),
                    error: None,
                }),
                Err(error) => items.push(TransferResumeItem {
                    transfer_id,
                    result: None,
                    error: Some(error),
                }),
            }
        }
        Ok(TransferResumeResult { items })
    }
}

fn build_status_view(state: &HubState, tenant: &str, record: TransferRecord) -> TransferStatusView {
    let source = resolve_library_for_tenant(state, &record.source.library_id, tenant)
        .ok()
        .cloned();
    let target = resolve_library_for_tenant(state, &record.target.library_id, tenant)
        .ok()
        .cloned();
    let mut source_online = false;
    let mut target_online = false;
    let mut source_receipt = None;
    let mut target_receipt = None;
    let mut source_asset = None;
    let mut target_asset = None;
    let mut source_error = None;
    let mut target_error = None;
    if let Some(source) = &source {
        match connect_verified_admin(source) {
            Ok(mut client) => {
                source_online = true;
                match client.admin_transfer_status(&TransferStatusParams {
                    transfer_id: record.transfer_id.clone(),
                }) {
                    Ok(status) => source_receipt = status.export,
                    Err(error) => source_error = Some(error.to_string()),
                }
                match admin_asset_get(&mut client, source, &record.asset_id) {
                    Ok(asset) => source_asset = Some(asset_info_from_view(&asset)),
                    Err(error) => source_error = Some(error.message),
                }
            }
            Err(error) => source_error = Some(error.message),
        }
    } else {
        source_error = Some("source library is not registered".to_string());
    }
    if let Some(target) = &target {
        match connect_verified_admin(target) {
            Ok(mut client) => {
                target_online = true;
                match client.admin_transfer_status(&TransferStatusParams {
                    transfer_id: record.transfer_id.clone(),
                }) {
                    Ok(status) => target_receipt = status.import,
                    Err(error) => target_error = Some(error.to_string()),
                }
                match admin_asset_get(&mut client, target, &record.asset_id) {
                    Ok(asset) => target_asset = Some(asset_info_from_view(&asset)),
                    Err(error) => target_error = Some(error.message),
                }
            }
            Err(error) => target_error = Some(error.message),
        }
    } else {
        target_error = Some("target library is not registered".to_string());
    }
    let mut verification = Vec::new();
    let verified = if record.state == "completed" && source_online && target_online {
        let mut ok = true;
        match &source_asset {
            Some(asset) if asset.lifecycle == LifecycleState::Trashed => {}
            Some(asset) if asset.lifecycle == LifecycleState::Purged => {
                verification.push("source_purged".to_string());
            }
            Some(asset) => {
                ok = false;
                verification.push(format!("source_lifecycle_{:?}", asset.lifecycle).to_lowercase());
            }
            None => {
                ok = false;
                verification.push("source_asset_missing".to_string());
            }
        }
        match &target_asset {
            Some(asset) if asset.lifecycle == LifecycleState::Active => {
                let expected = record
                    .current_version_id
                    .clone()
                    .or_else(|| record.source_version_id.clone());
                if let Some(expected) = expected
                    && asset.current_version_id.as_deref() != Some(expected.as_str())
                {
                    ok = false;
                    verification.push("target_version_mismatch".to_string());
                }
            }
            Some(asset) => {
                ok = false;
                verification.push(format!("target_lifecycle_{:?}", asset.lifecycle).to_lowercase());
            }
            None => {
                ok = false;
                verification.push("target_asset_missing".to_string());
            }
        }
        if record.package_digest.is_some() {
            let source_digest = source_receipt
                .as_ref()
                .and_then(|receipt| receipt.package_digest.clone());
            let target_digest = target_receipt
                .as_ref()
                .and_then(|receipt| receipt.package_digest.clone());
            if source_digest != record.package_digest {
                ok = false;
                verification.push("source_receipt_digest_mismatch".to_string());
            }
            if target_digest != record.package_digest {
                ok = false;
                verification.push("target_receipt_digest_mismatch".to_string());
            }
            if source_receipt
                .as_ref()
                .map(|receipt| receipt.state.as_str())
                != Some("finalized")
            {
                ok = false;
                verification.push("source_receipt_not_finalized".to_string());
            }
            if target_receipt
                .as_ref()
                .map(|receipt| receipt.state.as_str())
                != Some("imported")
            {
                ok = false;
                verification.push("target_receipt_not_imported".to_string());
            }
        } else {
            ok = false;
            verification.push("missing_package_digest".to_string());
        }
        Some(ok)
    } else {
        if record.state == "completed" && !source_online {
            verification.push("source_offline".to_string());
        }
        if record.state == "completed" && !target_online {
            verification.push("target_offline".to_string());
        }
        None
    };
    TransferStatusView {
        record,
        source_online,
        target_online,
        source_receipt,
        target_receipt,
        source_asset,
        target_asset,
        source_error,
        target_error,
        verified,
        verification,
    }
}
