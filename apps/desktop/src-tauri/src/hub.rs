//! Read-only multi-library status and cross-library search for the desktop.
//!
//! The hub directory always resolves from `SHIORI_HUB_DIR` or the platform
//! user-state default; the WebView never supplies a filesystem path. Queries go
//! through `shiori-hub`, so each registered Core still enforces permissions,
//! lifecycle filters and its own retrieval pipeline.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;
use serde_json::Value;
use shiori_api::{ApiError, ErrorCode};
use shiori_hub::library::probe_library_record;
use shiori_hub::{Hub, HubError, HubSearchParams, HubSearchResult};

use crate::core::errors::worker_error;

#[derive(Debug, Serialize)]
pub(crate) struct HubLibraryView {
    alias: String,
    library_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    weight: f64,
    library_dir: String,
    runtime_dir: String,
    added_at: String,
    online: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    schema_version: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    served_library_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    matches_registration: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct HubStatusResult {
    hub_dir: String,
    libraries: Vec<HubLibraryView>,
}

pub(crate) fn hub_error_to_api(error: HubError) -> ApiError {
    let code = match error.code.as_str() {
        "invalid_request" => ErrorCode::InvalidRequest,
        "not_found" | "unknown_library" => ErrorCode::NotFound,
        "conflict" | "library_mismatch" => ErrorCode::Conflict,
        _ => ErrorCode::Internal,
    };
    let mut details: BTreeMap<String, Value> = match error.details {
        Value::Object(map) => map.into_iter().collect(),
        Value::Null => BTreeMap::new(),
        other => {
            let mut map = BTreeMap::new();
            map.insert("details".to_string(), other);
            map
        }
    };
    details
        .entry("hub_code".to_string())
        .or_insert_with(|| Value::String(error.code.clone()));
    ApiError::new(code, error.message).with_details(details)
}

pub(crate) fn hub_status_at(hub_dir: &Path) -> Result<HubStatusResult, ApiError> {
    let hub = Hub::new(hub_dir);
    let state = hub.load_state().map_err(hub_error_to_api)?;
    let libraries = state
        .libraries
        .iter()
        .filter(|record| record.tenant_id_or_default() == hub.tenant_id())
        .map(|record| {
            let probe = probe_library_record(record);
            HubLibraryView {
                alias: record.alias.clone(),
                library_id: record.library_id.clone(),
                name: record.name.clone(),
                weight: record.weight,
                library_dir: record.library_dir.clone(),
                runtime_dir: record.runtime_dir.clone(),
                added_at: record.added_at.clone(),
                online: probe.online,
                schema_version: probe.schema_version,
                served_library_id: probe.served_library_id,
                matches_registration: probe.matches_registration,
                error_code: probe.error_code,
                error: probe.error,
            }
        })
        .collect();
    Ok(HubStatusResult {
        hub_dir: hub.hub_dir.to_string_lossy().into_owned(),
        libraries,
    })
}

pub(crate) fn hub_search_at(
    hub_dir: &Path,
    query: Option<String>,
    libraries: Option<Vec<String>>,
    limit: Option<u32>,
) -> Result<HubSearchResult, ApiError> {
    let query = query
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let libraries = libraries
        .map(|values| {
            values
                .into_iter()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|values| !values.is_empty());
    let hub = Hub::new(hub_dir);
    hub.search(HubSearchParams {
        query,
        filters: shiori_api::SearchFilters::default(),
        limit,
        cursor: None,
        libraries,
        principal: None,
        ..HubSearchParams::default()
    })
    .map_err(hub_error_to_api)
}

#[tauri::command]
pub(crate) async fn hub_libraries() -> Result<HubStatusResult, ApiError> {
    let hub_dir = shiori_hub::state::default_hub_dir();
    tauri::async_runtime::spawn_blocking(move || hub_status_at(&hub_dir))
        .await
        .map_err(|error| worker_error("read hub libraries", error))?
}

#[tauri::command]
pub(crate) async fn hub_search(
    query: Option<String>,
    libraries: Option<Vec<String>>,
    limit: Option<u32>,
) -> Result<HubSearchResult, ApiError> {
    let hub_dir = shiori_hub::state::default_hub_dir();
    tauri::async_runtime::spawn_blocking(move || hub_search_at(&hub_dir, query, libraries, limit))
        .await
        .map_err(|error| worker_error("search hub libraries", error))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use shiori_hub::state::{HubState, LibraryRecord, push_audit};

    fn temp_hub(label: &str) -> std::path::PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "shiori-hub-test-{}-{label}-{unique}",
            std::process::id()
        ))
    }

    #[test]
    fn hub_status_lists_registered_libraries_and_offline_errors() {
        let dir = temp_hub("status");
        let _ = std::fs::remove_dir_all(&dir);
        let hub = Hub::new(&dir);
        let empty = hub_status_at(&dir).expect("empty hub status");
        assert!(empty.libraries.is_empty());
        assert!(empty.hub_dir.ends_with("status") || !empty.hub_dir.is_empty());

        let mut state = HubState::default();
        state.libraries.push(LibraryRecord {
            alias: "alpha".to_string(),
            library_id: "lib-alpha".to_string(),
            library_dir: "/nonexistent/library".to_string(),
            runtime_dir: "/nonexistent/runtime".to_string(),
            tenant_id: "default".to_string(),
            name: Some("Alpha".to_string()),
            weight: 1.5,
            added_at: "2026-12-24T00:00:00Z".to_string(),
            data_address: None,
            admin_address: None,
            admin_token_env: None,
            admin_token_file: None,
        });
        push_audit(&mut state, "test", json!({}));
        hub.save_state(&mut state).expect("save hub state");

        let status = hub_status_at(&dir).expect("hub status");
        assert_eq!(status.libraries.len(), 1);
        let item = &status.libraries[0];
        assert_eq!(item.alias, "alpha");
        assert_eq!(item.name.as_deref(), Some("Alpha"));
        assert_eq!(item.weight, 1.5);
        assert!(!item.online);
        assert_eq!(item.error_code.as_deref(), Some("library_offline"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hub_errors_keep_stable_codes_and_details() {
        let error = HubError::new("unknown_library", "library `x` is not registered")
            .with_detail("library", "x");
        let api = hub_error_to_api(error);
        assert_eq!(api.code, ErrorCode::NotFound);
        assert_eq!(
            api.details["hub_code"],
            Value::String("unknown_library".to_string())
        );
        assert_eq!(api.details["library"], Value::String("x".to_string()));

        let online = hub_error_to_api(HubError::new("library_offline", "offline"));
        assert_eq!(online.code, ErrorCode::Internal);
        assert_eq!(
            online.details["hub_code"],
            Value::String("library_offline".to_string())
        );

        let conflict = hub_error_to_api(
            HubError::new("conflict", "changed").with_detail("reason", "cursor_mismatch"),
        );
        assert_eq!(conflict.code, ErrorCode::Conflict);
        assert_eq!(
            conflict.details["reason"],
            Value::String("cursor_mismatch".to_string())
        );
    }
}
