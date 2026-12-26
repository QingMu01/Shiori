//! Verification of staged output and publish prechecks against current authority.

use std::fs::{self};
use std::path::Path;

use serde_json::{Value, json};
use shiori_api::{
    ApiError, EXPORT_MANIFEST_SCHEMA, ErrorCode, ExportItemStatus, ExportJobItemResult,
    ExportManifest, ExportManifestItem,
};

use super::deliveries::DeliveryRow;
use super::job_items::{DeliveryItemRow, load_delivery_items};
use super::spec::with_item_context;
use super::staging::safe_manifest_relative;
use crate::assets;
use crate::process::auth::sha256_hex;
use crate::process::state::CoreState;
use crate::storage::time::now_epoch;

pub(super) fn verify_published_target(
    target: &Path,
    manifest_json: &str,
    manifest_sha256: &str,
) -> Result<ExportManifest, ()> {
    let meta = fs::symlink_metadata(target).map_err(|_| ())?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(());
    }
    let manifest_path = target.join("manifest.json");
    let manifest_meta = fs::symlink_metadata(&manifest_path).map_err(|_| ())?;
    if manifest_meta.file_type().is_symlink() || !manifest_meta.is_file() {
        return Err(());
    }
    let bytes = fs::read(&manifest_path).map_err(|_| ())?;
    if sha256_hex(&bytes) != manifest_sha256 || bytes != manifest_json.as_bytes() {
        return Err(());
    }
    let manifest: ExportManifest = serde_json::from_slice(&bytes).map_err(|_| ())?;
    if manifest.schema != EXPORT_MANIFEST_SCHEMA {
        return Err(());
    }
    for item in &manifest.items {
        for output in &item.outputs {
            let relative = safe_manifest_relative(&output.path).ok_or(())?;
            let path = target.join(relative);
            let meta = fs::symlink_metadata(&path).map_err(|_| ())?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(());
            }
            if meta.len() != output.size_bytes {
                return Err(());
            }
            let (sha, size) = crate::preview::media::file_sha256(&path).map_err(|_| ())?;
            if size != output.size_bytes || sha != output.sha256 {
                return Err(());
            }
        }
    }
    Ok(manifest)
}

pub(super) fn missing_candidate_error(
    item: &ExportManifestItem,
    path: &str,
    error: &std::io::Error,
) -> ApiError {
    ApiError::new(
        ErrorCode::Internal,
        format!("export candidate missing: {error}"),
    )
    .with_detail("reason", "output_verification_failed")
    .with_detail("item_index", item.index)
    .with_detail("asset_id", item.source.asset_id.clone())
    .with_detail("path", path)
    .with_detail("field", "exists")
}

fn encode_verification_failures(failures: &[ApiError]) -> Value {
    Value::Array(
        failures
            .iter()
            .map(|failure| {
                json!({
                    "code": failure.code.as_str(),
                    "message": failure.message,
                    "retryable": failure.retryable,
                    "details": failure.details,
                })
            })
            .collect(),
    )
}

pub(super) fn aggregate_verification_failures(failures: Vec<ApiError>) -> ApiError {
    let retryable = failures
        .iter()
        .any(|failure| failure.code == ErrorCode::Internal);
    let code = if retryable {
        ErrorCode::Internal
    } else {
        ErrorCode::InvalidRequest
    };
    let mut error = ApiError::new(code, "export output verification failed");
    if let Some(first) = failures.first() {
        error.details = first.details.clone();
    }
    error.details.insert(
        "reason".to_string(),
        Value::String("output_verification_failed".to_string()),
    );
    error.details.insert(
        "failures".to_string(),
        encode_verification_failures(&failures),
    );
    error
}

pub(super) fn verification_error_from_output(
    item_index: u32,
    asset_id: &str,
    path: &str,
    field: &str,
) -> ApiError {
    ApiError::new(
        ErrorCode::InvalidRequest,
        "export output verification failed",
    )
    .with_detail("reason", "output_verification_failed")
    .with_detail("item_index", item_index)
    .with_detail("asset_id", asset_id)
    .with_detail("path", path)
    .with_detail("field", field)
}

fn normalize_verification_failure(error: &ApiError) -> Option<(u32, ApiError)> {
    if error.details.get("reason").and_then(Value::as_str) != Some("output_verification_failed") {
        return None;
    }
    let item_index = error
        .details
        .get("item_index")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())?;
    let mut item_error = ApiError::new(
        ErrorCode::InvalidRequest,
        "export output verification failed",
    );
    item_error.details = error.details.clone();
    item_error.details.insert(
        "reason".to_string(),
        Value::String("output_verification_failed".to_string()),
    );
    Some((item_index, item_error))
}

fn verification_failures_from_error(error: &ApiError) -> Vec<(u32, ApiError)> {
    if let Some(entries) = error.details.get("failures").and_then(Value::as_array) {
        let mut failures = Vec::new();
        for entry in entries {
            if let Ok(item_error) = serde_json::from_value::<ApiError>(entry.clone())
                && let Some(normalized) = normalize_verification_failure(&item_error)
            {
                failures.push(normalized);
            }
        }
        return failures;
    }
    normalize_verification_failure(error).into_iter().collect()
}

pub(super) fn apply_verification_failure_to_results(
    results: &mut [ExportJobItemResult],
    error: &ApiError,
) -> bool {
    let failures = verification_failures_from_error(error);
    let mut applied = false;
    for (item_index, item_error) in failures {
        let Some(result) = results.iter_mut().find(|result| result.index == item_index) else {
            continue;
        };
        if !result.ok {
            continue;
        }
        result.ok = false;
        result.status = ExportItemStatus::Failed;
        result.output_count = 0;
        result.output_bytes = 0;
        result.error = Some(item_error);
        applied = true;
    }
    applied
}

pub(super) fn publish_precheck_reason(
    state: &CoreState,
    delivery: &DeliveryRow,
) -> Result<Option<String>, ApiError> {
    let now = now_epoch();
    {
        let conn = state.db.lock();
        let scope = crate::access::AccessScope::for_delivery_owner(
            &conn,
            &delivery.owner_kind,
            delivery.owner_session_id.as_deref(),
        )?;
        if scope.is_restricted() {
            let items = load_delivery_items(&conn, &delivery.delivery_id)?;
            for item in &items {
                if !scope.can_read_asset_by_id(&conn, &item.asset_id)? {
                    return Ok(Some("asset_out_of_scope".to_string()));
                }
            }
        }
    }
    if delivery.owner_kind == "session" {
        let conn = state.db.lock();
        let Some(session_id) = delivery.owner_session_id.as_deref() else {
            return Ok(Some("session_revoked".to_string()));
        };
        let Some(row) = crate::process::sessions::find_session_by_id(&conn, session_id)? else {
            return Ok(Some("session_revoked".to_string()));
        };
        if row.revoked_at.is_some() {
            return Ok(Some("session_revoked".to_string()));
        }
        if row.is_expired_at(now) {
            return Ok(Some("session_expired".to_string()));
        }
    }
    let target = Path::new(&delivery.target_path);
    if !target.is_absolute() {
        return Ok(Some("target_changed".to_string()));
    }
    match fs::symlink_metadata(target) {
        Ok(_) => return Ok(Some("target_exists".to_string())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Ok(Some("target_changed".to_string())),
    }
    let Some(parent) = target.parent() else {
        return Ok(Some("target_changed".to_string()));
    };
    let Ok(parent_canonical) = fs::canonicalize(parent) else {
        return Ok(Some("target_changed".to_string()));
    };
    if !parent_canonical.is_dir() {
        return Ok(Some("target_changed".to_string()));
    }
    let Some(name) = target.file_name() else {
        return Ok(Some("target_changed".to_string()));
    };
    let canonical_target = parent_canonical.join(name);
    if canonical_target != target {
        return Ok(Some("target_changed".to_string()));
    }
    let library_canonical = fs::canonicalize(state.library.root())
        .unwrap_or_else(|_| state.library.root().to_path_buf());
    let runtime_canonical =
        fs::canonicalize(&state.runtime_dir).unwrap_or_else(|_| state.runtime_dir.clone());
    let overlaps = |forbidden: &Path| {
        canonical_target == forbidden
            || canonical_target.starts_with(forbidden)
            || forbidden.starts_with(&canonical_target)
    };
    if overlaps(&library_canonical) || overlaps(&runtime_canonical) {
        return Ok(Some("target_not_allowed".to_string()));
    }
    Ok(None)
}

pub(super) fn recheck_assets_before_publish(
    state: &CoreState,
    delivery: &DeliveryRow,
    rows: &[DeliveryItemRow],
    results: &[ExportJobItemResult],
) -> Result<Option<Vec<ExportJobItemResult>>, ApiError> {
    let mut updated = results.to_vec();
    let mut changed = false;
    let conn = state.db.lock();
    let scope = crate::access::AccessScope::for_delivery_owner(
        &conn,
        &delivery.owner_kind,
        delivery.owner_session_id.as_deref(),
    )?;
    for row in rows {
        let Some(position) = updated.iter().position(|result| result.index == row.index) else {
            continue;
        };
        if !updated[position].ok {
            continue;
        }
        let error = match assets::load_asset(&conn, &row.asset_id)? {
            None => Some(ApiError::new(ErrorCode::NotFound, "resource not found")),
            Some(asset) if !scope.can_read_asset(&asset.asset_id, &asset.placement_path) => Some(
                ApiError::new(ErrorCode::NotFound, "resource not found")
                    .with_detail("reason", "asset_out_of_scope"),
            ),
            Some(asset) => match asset.lifecycle {
                shiori_api::LifecycleState::Active => {
                    if row.bind_current
                        && asset.current_version_id.as_deref() != Some(row.version_id.as_str())
                    {
                        match asset.current_version_id.as_deref() {
                            Some(current) => {
                                Some(assets::stale_version_error(&conn, &row.asset_id, current))
                            }
                            None => Some(ApiError::new(ErrorCode::NotFound, "resource not found")),
                        }
                    } else {
                        None
                    }
                }
                shiori_api::LifecycleState::Trashed => Some(
                    ApiError::new(ErrorCode::Conflict, "asset is not active")
                        .with_detail("reason", "asset_not_active"),
                ),
                shiori_api::LifecycleState::Purged => Some(
                    ApiError::new(ErrorCode::NotFound, "resource not found")
                        .with_detail("reason", "asset_purged"),
                ),
            },
        };
        if let Some(error) = error {
            let result = &mut updated[position];
            result.ok = false;
            result.status = ExportItemStatus::Failed;
            result.output_count = 0;
            result.output_bytes = 0;
            result.error = Some(with_item_context(error, row.index, &row.asset_id));
            changed = true;
        }
    }
    Ok(changed.then_some(updated))
}
