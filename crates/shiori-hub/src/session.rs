//! Core client helpers: verified admin connections and self-service data
//! sessions scoped to the hub's configured principal.

use std::path::Path;
use std::time::Instant;

use serde_json::Value;
use shiori_api::{
    AdminServerInfo, ApiClient, ClientError, IssueSessionResult, OpenSessionParams, PrincipalRef,
};

use crate::error::{HubError, core_client_error};
use crate::state::LibraryRecord;

pub fn canonical_or_self(path: &Path) -> std::path::PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub fn library_offline(record: &LibraryRecord, message: impl Into<String>) -> HubError {
    HubError::new(
        "library_offline",
        format!("library `{}` is offline: {}", record.alias, message.into()),
    )
    .with_detail("library_alias", record.alias.clone())
    .with_detail("library_id", record.library_id.clone())
}

pub fn library_unavailable(
    record: &LibraryRecord,
    code: &str,
    message: impl Into<String>,
) -> HubError {
    HubError::new(code, message)
        .with_detail("library_alias", record.alias.clone())
        .with_detail("library_id", record.library_id.clone())
}

pub fn probe_admin(record: &LibraryRecord) -> Result<(ApiClient, AdminServerInfo), HubError> {
    let mut client = ApiClient::connect_admin(Path::new(&record.runtime_dir))
        .map_err(|error| library_offline(record, error.to_string()))?;
    let info = client
        .admin_server_info()
        .map_err(|error| library_offline(record, error.to_string()))?;
    Ok((client, info))
}

pub fn verify_admin_info(record: &LibraryRecord, info: &AdminServerInfo) -> Result<(), HubError> {
    if info.server.library_id != record.library_id {
        return Err(library_unavailable(
            record,
            "library_mismatch",
            format!(
                "core at {} serves library {} but registration expects {}",
                record.runtime_dir, info.server.library_id, record.library_id
            ),
        ));
    }
    let expected_library = canonical_or_self(Path::new(&record.library_dir));
    let actual_library = canonical_or_self(Path::new(&info.library_path));
    if expected_library != actual_library {
        return Err(library_unavailable(
            record,
            "library_mismatch",
            format!(
                "core library path {} does not match registered {}",
                info.library_path, record.library_dir
            ),
        ));
    }
    let expected_runtime = canonical_or_self(Path::new(&record.runtime_dir));
    let actual_runtime = canonical_or_self(Path::new(&info.runtime_dir));
    if expected_runtime != actual_runtime {
        return Err(library_unavailable(
            record,
            "library_mismatch",
            format!(
                "core runtime path {} does not match registered {}",
                info.runtime_dir, record.runtime_dir
            ),
        ));
    }
    Ok(())
}

pub fn connect_verified_admin(record: &LibraryRecord) -> Result<ApiClient, HubError> {
    let (client, info) = probe_admin(record)?;
    verify_admin_info(record, &info)?;
    Ok(client)
}

pub fn open_data_session(
    record: &LibraryRecord,
    principal: &PrincipalRef,
) -> Result<ApiClient, HubError> {
    let mut public = ApiClient::connect_data_public(Path::new(&record.runtime_dir))
        .map_err(|error| library_offline(record, error.to_string()))?;
    let params = OpenSessionParams {
        principal: principal.clone(),
        adapter: "shiori-hub".to_string(),
        client_name: Some("shiori-hub".to_string()),
    };
    let opened: IssueSessionResult = public.call("session.open", &params).map_err(|error| {
        core_client_error(&record.alias, &record.library_id, "session.open", error)
    })?;
    // The data channel is unauthenticated bootstrap; confirm the Core at the
    // registered runtime actually serves the registered library before any
    // read or transfer uses the session identity.
    if opened.session.scope.library_id != record.library_id {
        return Err(library_unavailable(
            record,
            "library_mismatch",
            format!(
                "data session at {} is scoped to library {} but registration expects {}",
                record.runtime_dir, opened.session.scope.library_id, record.library_id
            ),
        )
        .with_detail("served_library_id", opened.session.scope.library_id.clone()));
    }
    ApiClient::connect_data(Path::new(&record.runtime_dir), opened.token)
        .map_err(|error| library_offline(record, error.to_string()))
}

pub fn call_admin_value(
    record: &LibraryRecord,
    method: &str,
    params: Value,
    idempotency_key: Option<&str>,
) -> Result<Value, HubError> {
    let mut client = connect_verified_admin(record)?;
    client
        .call_value(method, params, idempotency_key)
        .map_err(|error| core_client_error(&record.alias, &record.library_id, method, error))
}

pub fn call_data_value(
    record: &LibraryRecord,
    principal: &PrincipalRef,
    method: &str,
    params: Value,
) -> Result<Value, HubError> {
    let mut client = open_data_session(record, principal)?;
    client
        .call_value(method, params, None)
        .map_err(|error| core_client_error(&record.alias, &record.library_id, method, error))
}

pub fn timed<T>(label: &str, f: impl FnOnce() -> T) -> (T, u64) {
    let started = Instant::now();
    let value = f();
    let _ = label;
    (value, started.elapsed().as_millis() as u64)
}

pub fn client_error_to_hub(record: &LibraryRecord, context: &str, error: ClientError) -> HubError {
    core_client_error(&record.alias, &record.library_id, context, error)
}
