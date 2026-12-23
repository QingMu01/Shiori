//! Core client helpers: verified admin connections and self-service data
//! sessions scoped to the hub's configured principal.
//!
//! Library registrations choose their transport per channel: an explicit TCP
//! address, the runtime `admin.tcp`/`data.tcp` descriptor written by Core, or
//! the local socket/named pipe fallback. Admin tokens come from an environment
//! variable, a file, or `<runtime>/admin.token`; values never enter hub state,
//! logs or error details.

use std::net::SocketAddr;
use std::path::Path;
use std::time::Instant;

use serde_json::Value;
use shiori_api::{
    AdminServerInfo, ApiClient, Channel, ClientError, IssueSessionResult, OpenSessionParams,
    PrincipalRef,
};

use crate::error::{HubError, core_client_error};
use crate::state::LibraryRecord;

pub const ALLOW_REMOTE_HUB_CONNECT_ENV: &str = "SHIORI_ALLOW_REMOTE_HUB_CONNECT";

pub fn canonical_or_self(path: &Path) -> std::path::PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn normalized_path(path: &Path) -> std::path::PathBuf {
    match std::fs::canonicalize(path) {
        Ok(canonical) => canonical,
        Err(_) => {
            let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
            let text = absolute.to_string_lossy();
            let trimmed = text.trim_end_matches(['/', '\\']);
            if trimmed.is_empty() {
                absolute
            } else {
                std::path::PathBuf::from(trimmed)
            }
        }
    }
}

pub fn paths_match(left: &Path, right: &Path) -> bool {
    normalized_path(left) == normalized_path(right)
}

fn remote_connect_allowed() -> bool {
    std::env::var(ALLOW_REMOTE_HUB_CONNECT_ENV)
        .map(|value| value.trim() == "1")
        .unwrap_or(false)
}

/// Hub direct connections default to literal loopback addresses. Non-loopback
/// addresses require an explicit environment opt-in and must sit behind a TLS
/// proxy, SSH tunnel or other protected transport.
pub fn validate_transport_address(addr: &str, field: &str) -> Result<String, HubError> {
    let trimmed = addr.trim();
    if trimmed.is_empty() || trimmed != addr {
        return Err(HubError::new(
            "invalid_request",
            format!("{field} must not be empty or padded"),
        )
        .with_detail("field", field)
        .with_detail("reason", "invalid_address"));
    }
    let socket: SocketAddr = trimmed.parse().map_err(|_| {
        HubError::new(
            "invalid_request",
            format!("{field} must be an IP:PORT literal address"),
        )
        .with_detail("field", field)
        .with_detail("reason", "invalid_address")
    })?;
    if !socket.ip().is_loopback() && !remote_connect_allowed() {
        return Err(HubError::new(
            "invalid_request",
            format!(
                "{field} must be a loopback address unless {ALLOW_REMOTE_HUB_CONNECT_ENV}=1 is set; protect remote connections with a TLS proxy or SSH tunnel"
            ),
        )
        .with_detail("field", field)
        .with_detail("reason", "remote_address_not_allowed"));
    }
    Ok(trimmed.to_string())
}

fn descriptor_address(
    record: &LibraryRecord,
    channel: Channel,
) -> Result<Option<String>, HubError> {
    let runtime = Path::new(&record.runtime_dir);
    let descriptor = shiori_api::tcp_descriptor_path(runtime, channel);
    match shiori_api::read_tcp_descriptor(runtime, channel) {
        Ok(Some(addr)) => {
            let field = match channel {
                Channel::Admin => "admin_address",
                Channel::Data => "data_address",
            };
            validate_transport_address(&addr, field).map(Some)
        }
        Ok(None) => Ok(None),
        Err(error) => Err(library_offline(
            record,
            format!(
                "failed to read TCP descriptor {}: {error}",
                descriptor.display()
            ),
        )),
    }
}

fn record_admin_address(record: &LibraryRecord) -> Result<Option<String>, HubError> {
    if let Some(addr) = &record.admin_address {
        return validate_transport_address(addr, "admin_address").map(Some);
    }
    descriptor_address(record, Channel::Admin)
}

fn record_data_address(record: &LibraryRecord) -> Result<Option<String>, HubError> {
    if let Some(addr) = &record.data_address {
        return validate_transport_address(addr, "data_address").map(Some);
    }
    descriptor_address(record, Channel::Data)
}

fn resolve_admin_token(record: &LibraryRecord) -> Result<String, HubError> {
    if let Some(env_name) = &record.admin_token_env {
        let value = std::env::var(env_name).map_err(|_| {
            library_unavailable(
                record,
                "admin_token_unavailable",
                format!("environment variable `{env_name}` is not set or not readable"),
            )
        })?;
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Err(library_unavailable(
                record,
                "admin_token_unavailable",
                format!("environment variable `{env_name}` is empty"),
            ));
        }
        return Ok(trimmed.to_string());
    }
    if let Some(path) = &record.admin_token_file {
        return shiori_api::read_admin_token_file(Path::new(path)).map_err(|error| {
            library_unavailable(
                record,
                "admin_token_unavailable",
                format!("failed to read admin token file `{path}`: {error}"),
            )
        });
    }
    shiori_api::read_admin_token_file(&Path::new(&record.runtime_dir).join("admin.token")).map_err(
        |error| {
            library_unavailable(
                record,
                "admin_token_unavailable",
                format!("failed to read runtime admin token: {error}"),
            )
        },
    )
}

/// Connects to the record's admin channel using the configured transport.
pub fn connect_admin_record(record: &LibraryRecord) -> Result<ApiClient, HubError> {
    let token = match resolve_admin_token(record) {
        Ok(token) => token,
        Err(error)
            if error.code == "admin_token_unavailable"
                && record.admin_token_env.is_none()
                && record.admin_token_file.is_none() =>
        {
            return Err(library_offline(
                record,
                "runtime admin token is unavailable",
            ));
        }
        Err(error) => return Err(error),
    };
    match record_admin_address(record)? {
        Some(addr) => ApiClient::connect_admin_tcp(&addr, token).map_err(|error| {
            library_offline(
                record,
                format!("failed to connect to Core at {addr}: {error}"),
            )
        }),
        None => ApiClient::connect_admin_with_token(Path::new(&record.runtime_dir), token).map_err(
            |error| {
                library_offline(
                    record,
                    format!(
                        "failed to connect to Core at {}: {error}",
                        record.runtime_dir
                    ),
                )
            },
        ),
    }
}

/// Public data bootstrap connection (`session.open`) using the configured
/// transport.
pub fn connect_data_public_record(record: &LibraryRecord) -> Result<ApiClient, HubError> {
    match record_data_address(record)? {
        Some(addr) => ApiClient::connect_data_tcp_public(&addr).map_err(|error| {
            library_offline(
                record,
                format!("failed to connect to Core data at {addr}: {error}"),
            )
        }),
        None => ApiClient::connect_data_public(Path::new(&record.runtime_dir)).map_err(|error| {
            library_offline(
                record,
                format!(
                    "failed to connect to Core data at {}: {error}",
                    record.runtime_dir
                ),
            )
        }),
    }
}

pub fn connect_data_record(record: &LibraryRecord, token: String) -> Result<ApiClient, HubError> {
    match record_data_address(record)? {
        Some(addr) => ApiClient::connect_data_tcp(&addr, token).map_err(|error| {
            library_offline(
                record,
                format!("failed to connect to Core data at {addr}: {error}"),
            )
        }),
        None => ApiClient::connect_data(Path::new(&record.runtime_dir), token).map_err(|error| {
            library_offline(
                record,
                format!(
                    "failed to connect to Core data at {}: {error}",
                    record.runtime_dir
                ),
            )
        }),
    }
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
    let mut client = connect_admin_record(record)?;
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
    let expected_library = Path::new(&record.library_dir);
    let actual_library = Path::new(&info.library_path);
    if !paths_match(expected_library, actual_library) {
        return Err(library_unavailable(
            record,
            "library_mismatch",
            format!(
                "core library path {} does not match registered {}",
                info.library_path, record.library_dir
            ),
        ));
    }
    let expected_runtime = Path::new(&record.runtime_dir);
    let actual_runtime = Path::new(&info.runtime_dir);
    if !paths_match(expected_runtime, actual_runtime) {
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
    let mut public = connect_data_public_record(record)?;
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
    connect_data_record(record, opened.token)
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
