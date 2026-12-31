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
    AdminServerInfo, ApiClient, CapabilityTier, Channel, ClientError, ErrorCode,
    IssueSessionParams, IssueSessionResult, OpenSessionParams, PrincipalRef,
};

use crate::error::{HubError, core_client_error};
use crate::state::LibraryRecord;

pub const ALLOW_REMOTE_HUB_CONNECT_ENV: &str = "SHIORI_ALLOW_REMOTE_HUB_CONNECT";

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
    if let SocketAddr::V6(v6) = socket
        && v6.ip().to_ipv4_mapped().is_some()
    {
        return Err(HubError::new(
            "invalid_request",
            format!("{field} must not use an IPv4-mapped IPv6 address"),
        )
        .with_detail("field", field)
        .with_detail("reason", "mapped_address_not_allowed"));
    }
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

/// Classifies a connect-stage I/O failure so failover only treats an endpoint
/// as definitively stopped when the OS refused the connection or the local
/// endpoint is absent; timeouts and unreachable networks remain unverified.
pub fn connect_failure_outcome(error: &ClientError) -> &'static str {
    match error {
        ClientError::Io(io) => io_failure_outcome(io),
        ClientError::Protocol(_) => "protocol_error",
        ClientError::FrameTooLarge { .. } => "protocol_error",
        ClientError::Api(_) => "api_error",
    }
}

fn io_failure_outcome(error: &std::io::Error) -> &'static str {
    match error.kind() {
        std::io::ErrorKind::ConnectionRefused => "connection_refused",
        std::io::ErrorKind::NotFound => "endpoint_missing",
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => "timeout",
        std::io::ErrorKind::NetworkUnreachable
        | std::io::ErrorKind::HostUnreachable
        | std::io::ErrorKind::AddrNotAvailable => "unreachable",
        _ => "io_error",
    }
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
            let outcome = connect_failure_outcome(&error);
            library_offline(
                record,
                format!("failed to connect to Core at {addr}: {error}"),
            )
            .with_detail("connect_outcome", outcome)
        }),
        None => ApiClient::connect_admin_with_token(Path::new(&record.runtime_dir), token).map_err(
            |error| {
                let outcome = connect_failure_outcome(&error);
                library_offline(
                    record,
                    format!(
                        "failed to connect to Core at {}: {error}",
                        record.runtime_dir
                    ),
                )
                .with_detail("connect_outcome", outcome)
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
    let info = client.admin_server_info().map_err(|error| {
        let outcome = match &error {
            ClientError::Io(io) => io_failure_outcome(io),
            ClientError::Api(_) => "api_error",
            ClientError::Protocol(_) | ClientError::FrameTooLarge { .. } => "protocol_error",
        };
        library_offline(record, error.to_string()).with_detail("connect_outcome", outcome)
    })?;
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
    let expected_tenant = record.tenant_id_or_default();
    let actual_tenant = info.tenant_id.as_deref().unwrap_or("default");
    if expected_tenant != actual_tenant {
        return Err(library_unavailable(
            record,
            "tenant_mismatch",
            format!(
                "core belongs to tenant `{actual_tenant}` but registration expects `{expected_tenant}`"
            ),
        )
        .with_detail("reason", "tenant_mismatch")
        .with_detail("expected_tenant", expected_tenant.to_string())
        .with_detail("actual_tenant", actual_tenant.to_string()));
    }
    Ok(())
}

pub fn connect_verified_admin(record: &LibraryRecord) -> Result<ApiClient, HubError> {
    let (client, info) = probe_admin(record)?;
    verify_admin_info(record, &info)?;
    Ok(client)
}

fn data_identity_error(record: &LibraryRecord, context: &str, error: ClientError) -> HubError {
    match &error {
        ClientError::Api(api)
            if matches!(
                api.code,
                ErrorCode::Unauthenticated | ErrorCode::OutOfScope
            ) =>
        {
            HubError::new(
                "library_mismatch",
                format!(
                    "data channel at {} did not recognize the session issued by the registered Core",
                    record.runtime_dir
                ),
            )
            .with_detail("reason", "data_identity_mismatch")
            .with_detail("context", context)
            .with_detail("library_alias", record.alias.clone())
            .with_detail("library_id", record.library_id.clone())
            .with_detail("api_code", api.code.as_str())
        }
        _ => core_client_error(&record.alias, &record.library_id, context, error),
    }
}

fn verify_data_identity(
    record: &LibraryRecord,
    admin_info: &AdminServerInfo,
    issued: &IssueSessionResult,
    principal: &PrincipalRef,
    data: &mut ApiClient,
) -> Result<(), HubError> {
    let server = data
        .server_info()
        .map_err(|error| data_identity_error(record, "server.info", error))?;
    if server.library_id != record.library_id || server.library_id != admin_info.server.library_id {
        return Err(HubError::new(
            "library_mismatch",
            format!(
                "data channel serves library {} while admin channel serves {}",
                server.library_id, admin_info.server.library_id
            ),
        )
        .with_detail("reason", "data_library_mismatch")
        .with_detail("expected_library_id", record.library_id.clone())
        .with_detail("served_library_id", server.library_id.clone()));
    }
    if server.started_at != admin_info.server.started_at {
        return Err(HubError::new(
            "library_mismatch",
            "data channel belongs to a different Core instance than the admin channel",
        )
        .with_detail("reason", "data_instance_mismatch")
        .with_detail("expected_started_at", admin_info.server.started_at.clone())
        .with_detail("actual_started_at", server.started_at.clone()));
    }
    if let (Some(expected), Some(actual)) = (admin_info.server.pid, server.pid)
        && expected != actual
    {
        return Err(HubError::new(
            "library_mismatch",
            "data channel belongs to a different Core process than the admin channel",
        )
        .with_detail("reason", "data_instance_mismatch")
        .with_detail("expected_pid", expected)
        .with_detail("actual_pid", actual));
    }
    let who = data
        .session_info()
        .map_err(|error| data_identity_error(record, "session.info", error))?;
    let Some(session) = who.session else {
        return Err(HubError::new(
            "library_mismatch",
            "data channel did not report the delegated session",
        )
        .with_detail("reason", "data_session_mismatch"));
    };
    if who.is_admin
        || session.session_id != issued.session.session_id
        || session.scope.library_id != record.library_id
    {
        return Err(HubError::new(
            "library_mismatch",
            "data channel session identity does not match the issued session",
        )
        .with_detail("reason", "data_session_mismatch")
        .with_detail("expected_session_id", issued.session.session_id.clone())
        .with_detail("actual_session_id", session.session_id.clone())
        .with_detail("expected_library_id", record.library_id.clone())
        .with_detail("actual_library_id", session.scope.library_id.clone()));
    }
    if session.principal != *principal {
        return Err(HubError::new(
            "library_mismatch",
            "data channel session principal does not match the requested principal",
        )
        .with_detail("reason", "data_session_mismatch"));
    }
    Ok(())
}

pub fn open_data_session(
    record: &LibraryRecord,
    principal: &PrincipalRef,
) -> Result<ApiClient, HubError> {
    let (mut admin, admin_info) = probe_admin(record)?;
    verify_admin_info(record, &admin_info)?;
    let issued = match record_data_address(record)? {
        Some(_addr) => {
            let params = IssueSessionParams {
                principal: principal.clone(),
                adapter: "shiori-hub".to_string(),
                client_name: Some("shiori-hub".to_string()),
                tier: Some(CapabilityTier::ReadOnly),
                scope: None,
                ttl_seconds: None,
                quota: None,
            };
            admin.admin_session_issue(&params).map_err(|error| {
                core_client_error(
                    &record.alias,
                    &record.library_id,
                    "admin.session.issue",
                    error,
                )
            })?
        }
        None => {
            let mut public = connect_data_public_record(record)?;
            let params = OpenSessionParams {
                principal: principal.clone(),
                adapter: "shiori-hub".to_string(),
                client_name: Some("shiori-hub".to_string()),
            };
            public.call("session.open", &params).map_err(|error| {
                core_client_error(&record.alias, &record.library_id, "session.open", error)
            })?
        }
    };
    if issued.session.scope.library_id != record.library_id {
        return Err(library_unavailable(
            record,
            "library_mismatch",
            format!(
                "data session at {} is scoped to library {} but registration expects {}",
                record.runtime_dir, issued.session.scope.library_id, record.library_id
            ),
        )
        .with_detail("reason", "data_library_mismatch")
        .with_detail("served_library_id", issued.session.scope.library_id.clone()));
    }
    let mut data = connect_data_record(record, issued.token.clone())?;
    verify_data_identity(record, &admin_info, &issued, principal, &mut data)?;
    Ok(data)
}

fn data_only_unsupported(record: &LibraryRecord, message: impl Into<String>) -> HubError {
    library_offline(record, message).with_detail("reason", "data_only_unsupported")
}

/// Opens a read-only data session using only the local data endpoint. Unlike
/// [`open_data_session`] this never contacts the admin channel and never reads
/// an admin token, so it works for callers that only hold a hub registration.
/// TCP registrations and runtimes exposing TCP descriptors are rejected with a
/// stable `library_offline` / `data_only_unsupported` error.
pub fn open_data_only_session(
    record: &LibraryRecord,
    principal: &PrincipalRef,
) -> Result<ApiClient, HubError> {
    if record.data_address.is_some() || record.admin_address.is_some() {
        return Err(data_only_unsupported(
            record,
            format!(
                "library uses a configured TCP transport; data-only sessions require the local endpoint at {}",
                record.runtime_dir
            ),
        ));
    }
    let runtime = Path::new(&record.runtime_dir);
    let mut public = match ApiClient::connect_data_public(runtime) {
        Ok(client) => client,
        Err(error) => {
            // Local endpoint unavailable: if the runtime only exposes TCP
            // descriptors, data-only access is unsupported rather than merely
            // offline (MCP never falls back to admin-issued TCP sessions).
            for channel in [Channel::Data, Channel::Admin] {
                let descriptor = shiori_api::tcp_descriptor_path(runtime, channel);
                match shiori_api::read_tcp_descriptor(runtime, channel) {
                    Ok(Some(_)) => {
                        return Err(data_only_unsupported(
                            record,
                            format!(
                                "local data endpoint at {} is unavailable and the runtime only exposes TCP descriptor {}",
                                record.runtime_dir,
                                descriptor.display()
                            ),
                        ));
                    }
                    Ok(None) => {}
                    Err(descriptor_error) => {
                        return Err(library_offline(
                            record,
                            format!(
                                "failed to read TCP descriptor {}: {descriptor_error}",
                                descriptor.display()
                            ),
                        ));
                    }
                }
            }
            let outcome = connect_failure_outcome(&error);
            return Err(library_offline(
                record,
                format!(
                    "failed to connect to local Core data endpoint at {}: {error}",
                    record.runtime_dir
                ),
            )
            .with_detail("connect_outcome", outcome));
        }
    };
    let params = OpenSessionParams {
        principal: principal.clone(),
        adapter: "shiori-hub".to_string(),
        client_name: Some("shiori-hub".to_string()),
    };
    let issued = public.session_open(&params).map_err(|error| {
        core_client_error(&record.alias, &record.library_id, "session.open", error)
    })?;
    if issued.session.scope.library_id != record.library_id {
        return Err(library_unavailable(
            record,
            "library_mismatch",
            format!(
                "data session at {} is scoped to library {} but registration expects {}",
                record.runtime_dir, issued.session.scope.library_id, record.library_id
            ),
        )
        .with_detail("reason", "data_library_mismatch")
        .with_detail("served_library_id", issued.session.scope.library_id.clone()));
    }
    let mut data = ApiClient::connect_data(runtime, issued.token.clone()).map_err(|error| {
        let outcome = connect_failure_outcome(&error);
        library_offline(
            record,
            format!(
                "failed to connect to local Core data endpoint at {}: {error}",
                record.runtime_dir
            ),
        )
        .with_detail("connect_outcome", outcome)
    })?;
    let server = data
        .server_info()
        .map_err(|error| data_identity_error(record, "server.info", error))?;
    if server.library_id != record.library_id {
        return Err(HubError::new(
            "library_mismatch",
            format!(
                "data channel serves library {} but registration expects {}",
                server.library_id, record.library_id
            ),
        )
        .with_detail("reason", "data_library_mismatch")
        .with_detail("expected_library_id", record.library_id.clone())
        .with_detail("served_library_id", server.library_id.clone()));
    }
    let who = data
        .session_info()
        .map_err(|error| data_identity_error(record, "session.info", error))?;
    let Some(session) = who.session else {
        return Err(HubError::new(
            "library_mismatch",
            "data channel did not report the opened session",
        )
        .with_detail("reason", "data_session_mismatch"));
    };
    if who.is_admin
        || session.session_id != issued.session.session_id
        || session.scope.library_id != record.library_id
    {
        return Err(HubError::new(
            "library_mismatch",
            "data channel session identity does not match the opened session",
        )
        .with_detail("reason", "data_session_mismatch")
        .with_detail("expected_session_id", issued.session.session_id.clone())
        .with_detail("actual_session_id", session.session_id.clone())
        .with_detail("expected_library_id", record.library_id.clone())
        .with_detail("actual_library_id", session.scope.library_id.clone()));
    }
    if session.principal != *principal || who.principal != *principal {
        return Err(HubError::new(
            "library_mismatch",
            "data channel session principal does not match the requested principal",
        )
        .with_detail("reason", "data_session_mismatch"));
    }
    Ok(data)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use std::net::{SocketAddr, TcpListener};

    #[test]
    fn transport_address_rules_accept_only_literal_loopback() {
        assert_eq!(
            validate_transport_address("127.0.0.1:41000", "data_address").unwrap(),
            "127.0.0.1:41000"
        );
        assert_eq!(
            validate_transport_address("127.10.0.1:41000", "data_address").unwrap(),
            "127.10.0.1:41000"
        );
        assert_eq!(
            validate_transport_address("[::1]:41000", "admin_address").unwrap(),
            "[::1]:41000"
        );
        for (addr, reason) in [
            ("localhost:41000", "invalid_address"),
            ("example.com:41000", "invalid_address"),
            ("0.0.0.0:41000", "remote_address_not_allowed"),
            ("[::]:41000", "remote_address_not_allowed"),
            ("[::ffff:127.0.0.1]:41000", "mapped_address_not_allowed"),
            (" 127.0.0.1:41000", "invalid_address"),
        ] {
            let error = validate_transport_address(addr, "data_address").unwrap_err();
            assert_eq!(error.details["reason"], serde_json::json!(reason), "{addr}");
        }
    }

    #[test]
    fn connect_outcomes_distinguish_refused_from_timeout_and_unreachable() {
        let refused = ClientError::Io(io::Error::from(io::ErrorKind::ConnectionRefused));
        assert_eq!(connect_failure_outcome(&refused), "connection_refused");
        let missing = ClientError::Io(io::Error::from(io::ErrorKind::NotFound));
        assert_eq!(connect_failure_outcome(&missing), "endpoint_missing");
        let timeout = ClientError::Io(io::Error::from(io::ErrorKind::TimedOut));
        assert_eq!(connect_failure_outcome(&timeout), "timeout");
        let unreachable = ClientError::Io(io::Error::from(io::ErrorKind::NetworkUnreachable));
        assert_eq!(connect_failure_outcome(&unreachable), "unreachable");
    }

    #[test]
    fn tcp_connect_to_closed_port_is_classified_as_refused() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr: SocketAddr = listener.local_addr().expect("addr");
        drop(listener);
        let error = match ApiClient::connect_admin_tcp(&addr.to_string(), "token") {
            Ok(_) => panic!("closed port must refuse"),
            Err(error) => error,
        };
        assert_eq!(connect_failure_outcome(&error), "connection_refused");
    }

    fn sample_record(runtime_dir: &str, data_address: Option<&str>) -> LibraryRecord {
        LibraryRecord {
            alias: "main".to_string(),
            library_id: "lib-1".to_string(),
            library_dir: "/tmp/lib-1/library".to_string(),
            runtime_dir: runtime_dir.to_string(),
            tenant_id: "default".to_string(),
            name: None,
            weight: 1.0,
            added_at: "2026-12-24T00:00:00Z".to_string(),
            data_address: data_address.map(str::to_string),
            admin_address: None,
            admin_token_env: None,
            admin_token_file: None,
        }
    }

    fn sample_principal() -> PrincipalRef {
        PrincipalRef {
            kind: shiori_api::PrincipalKind::Ai,
            id: "shiori-hub".to_string(),
            display_name: None,
        }
    }

    #[test]
    fn data_only_session_rejects_tcp_registrations_and_descriptors() {
        let principal = sample_principal();
        let tcp_record = sample_record("/tmp/runtime", Some("127.0.0.1:41000"));
        let error = match open_data_only_session(&tcp_record, &principal) {
            Ok(_) => panic!("tcp registration must be rejected"),
            Err(error) => error,
        };
        assert_eq!(error.code, "library_offline");
        assert_eq!(
            error.details["reason"],
            serde_json::json!("data_only_unsupported")
        );

        let tmp = tempfile::tempdir().expect("tmp");
        let runtime = tmp.path().join("runtime");
        std::fs::create_dir_all(&runtime).expect("runtime");
        std::fs::write(runtime.join("data.tcp"), "127.0.0.1:41000\n").expect("descriptor");
        let descriptor_record = sample_record(&runtime.to_string_lossy(), None);
        let error = match open_data_only_session(&descriptor_record, &principal) {
            Ok(_) => panic!("TCP descriptor must be rejected"),
            Err(error) => error,
        };
        assert_eq!(error.code, "library_offline");
        assert_eq!(
            error.details["reason"],
            serde_json::json!("data_only_unsupported")
        );
    }
}
