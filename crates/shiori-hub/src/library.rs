//! Library registration, identity probing, tenant scoping, transport config
//! and host takeover (`library.failover`).

use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shiori_api::{ClientError, LATEST_LIBRARY_SCHEMA_VERSION, ServerInfo, TenantEnsureParams};

use crate::Hub;
use crate::error::HubError;
use crate::session::{
    connect_admin_record, open_data_session, paths_match, probe_admin, validate_transport_address,
    verify_admin_info,
};
use crate::state::{
    HubState, LibraryRecord, LibraryRef, TenantQuota, now_rfc3339, push_audit_for_tenant,
};

pub const MAX_ALIAS_CHARS: usize = 64;
const DEFAULT_FAILOVER_TIMEOUT_SECONDS: u64 = 10;
const MAX_FAILOVER_TIMEOUT_SECONDS: u64 = 3600;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LibraryTransportOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_token_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_token_file: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryProbeResult {
    pub alias: String,
    pub library_id: String,
    pub online: bool,
    pub library_path: String,
    pub runtime_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub served_library_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<ServerInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matches_registration: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryAddResult {
    pub library: LibraryRecord,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryListResult {
    pub libraries: Vec<LibraryRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryRemoveResult {
    pub alias: String,
    pub library_id: String,
    pub removed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryProbeListResult {
    pub libraries: Vec<LibraryProbeResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryFailoverParams {
    pub alias: String,
    pub library_dir: String,
    pub runtime_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_token_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_token_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryFailoverResult {
    pub library: LibraryRecord,
    pub previous: LibraryRecord,
    pub old_online: bool,
    pub shutdown_requested: bool,
}

fn invalid_alias(alias: &str) -> HubError {
    HubError::new(
        "invalid_request",
        "alias must be 1-64 characters of A-Za-z0-9._-",
    )
    .with_detail("field", "alias")
    .with_detail("reason", "invalid_alias")
    .with_detail("alias", alias)
}

pub fn validate_alias(alias: &str) -> Result<String, HubError> {
    let valid = !alias.is_empty()
        && alias.chars().count() <= MAX_ALIAS_CHARS
        && alias
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'));
    if !valid {
        return Err(invalid_alias(alias));
    }
    Ok(alias.to_string())
}

fn validate_weight(weight: f64) -> Result<f64, HubError> {
    if !weight.is_finite() || weight <= 0.0 || weight > 1000.0 {
        return Err(HubError::new(
            "invalid_request",
            "weight must be a finite number in (0, 1000]",
        )
        .with_detail("field", "weight")
        .with_detail("reason", "invalid_value"));
    }
    Ok(weight)
}

fn validate_name(name: &str) -> Result<(), HubError> {
    if name.trim().is_empty() || name.chars().count() > 200 {
        return Err(
            HubError::new("invalid_request", "name must be 1-200 characters")
                .with_detail("field", "name")
                .with_detail("reason", "invalid_value"),
        );
    }
    Ok(())
}

fn absolute_dir(raw: &str, field: &str, require_existing: bool) -> Result<PathBuf, HubError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(
            HubError::new("invalid_request", format!("{field} must not be empty"))
                .with_detail("field", field)
                .with_detail("reason", "invalid_value"),
        );
    }
    let path = PathBuf::from(trimmed);
    let absolute = std::path::absolute(&path).map_err(|error| {
        HubError::new(
            "invalid_request",
            format!("failed to resolve {field}: {error}"),
        )
        .with_detail("field", field)
    })?;
    if require_existing {
        let meta = fs::metadata(&absolute).map_err(|error| {
            HubError::new(
                "invalid_request",
                format!("{field} {} is not accessible: {error}", absolute.display()),
            )
            .with_detail("field", field)
            .with_detail("reason", "path_not_accessible")
        })?;
        if !meta.is_dir() {
            return Err(HubError::new(
                "invalid_request",
                format!("{field} {} is not a directory", absolute.display()),
            )
            .with_detail("field", field)
            .with_detail("reason", "not_directory"));
        }
    }
    Ok(absolute)
}

fn validate_transport_options(
    options: &LibraryTransportOptions,
) -> Result<LibraryTransportOptions, HubError> {
    if options.admin_token_env.is_some() && options.admin_token_file.is_some() {
        return Err(HubError::new(
            "invalid_request",
            "admin_token_env and admin_token_file are mutually exclusive",
        )
        .with_detail("field", "admin_token_env")
        .with_detail("reason", "conflicting_token_source"));
    }
    let data_address = match options.data_address.as_deref() {
        Some(addr) => Some(validate_transport_address(addr, "data_address")?),
        None => None,
    };
    let admin_address = match options.admin_address.as_deref() {
        Some(addr) => Some(validate_transport_address(addr, "admin_address")?),
        None => None,
    };
    let admin_token_env = match options.admin_token_env.as_deref() {
        Some(name) => {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return Err(
                    HubError::new("invalid_request", "admin_token_env must not be empty")
                        .with_detail("field", "admin_token_env")
                        .with_detail("reason", "invalid_value"),
                );
            }
            Some(trimmed.to_string())
        }
        None => None,
    };
    let admin_token_file = match options.admin_token_file.as_deref() {
        Some(path) => {
            let trimmed = path.trim();
            if trimmed.is_empty() {
                return Err(
                    HubError::new("invalid_request", "admin_token_file must not be empty")
                        .with_detail("field", "admin_token_file")
                        .with_detail("reason", "invalid_value"),
                );
            }
            let absolute = std::path::absolute(Path::new(trimmed)).map_err(|error| {
                HubError::new(
                    "invalid_request",
                    format!("failed to resolve admin_token_file: {error}"),
                )
                .with_detail("field", "admin_token_file")
                .with_detail("reason", "invalid_value")
            })?;
            let resolved = fs::canonicalize(&absolute).unwrap_or(absolute);
            Some(resolved.to_string_lossy().into_owned())
        }
        None => None,
    };
    Ok(LibraryTransportOptions {
        data_address,
        admin_address,
        admin_token_env,
        admin_token_file,
    })
}

fn tenant_quota(state: &HubState, tenant: &str) -> TenantQuota {
    state.tenant_quotas.get(tenant).cloned().unwrap_or_default()
}

fn ensure_library_quota(state: &HubState, tenant: &str) -> Result<(), HubError> {
    let quota = tenant_quota(state, tenant);
    if let Some(limit) = quota.max_libraries {
        let current = state
            .libraries
            .iter()
            .filter(|library| library.tenant_id_or_default() == tenant)
            .count() as u32;
        if current >= limit {
            return Err(HubError::new(
                "quota_exceeded",
                format!("tenant `{tenant}` reached its max_libraries limit of {limit}"),
            )
            .with_detail("quota", "max_libraries")
            .with_detail("limit", limit)
            .with_detail("current", current)
            .with_detail("tenant_id", tenant.to_string()));
        }
    }
    Ok(())
}

fn record_auth_fields(options: &LibraryTransportOptions) -> Value {
    json!({
        "data_address": options.data_address,
        "admin_address": options.admin_address,
        "admin_token_env": options.admin_token_env,
        "admin_token_file": options.admin_token_file,
    })
}

struct RegistrationIdentity<'a> {
    alias: &'a str,
    tenant: &'a str,
    library_id: &'a str,
    library_dir: &'a str,
    runtime_dir: &'a str,
    data_address: Option<&'a str>,
    admin_address: Option<&'a str>,
}

fn addresses_match(left: &str, right: &str) -> bool {
    match (left.parse::<SocketAddr>(), right.parse::<SocketAddr>()) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

fn conflict_with_existing(
    code: &str,
    reason: &str,
    message: String,
    existing: &LibraryRecord,
) -> HubError {
    HubError::new(code, message)
        .with_detail("reason", reason)
        .with_detail("existing_alias", existing.alias.clone())
        .with_detail(
            "existing_tenant_id",
            existing.tenant_id_or_default().to_string(),
        )
}

/// Rejects duplicate registrations across every tenant: library identity,
/// runtime/library paths and configured endpoints are globally exclusive so
/// tenants cannot alias the same Core or storage. Same-tenant alias conflicts
/// keep their dedicated reason; registering another tenant's Core reports
/// `tenant_mismatch` to match the Core tenant binding.
fn check_registration_conflicts(
    state: &HubState,
    proposed: &RegistrationIdentity<'_>,
) -> Result<(), HubError> {
    for existing in &state.libraries {
        if existing.tenant_id_or_default() == proposed.tenant && existing.alias == proposed.alias {
            return Err(HubError::new(
                "conflict",
                format!("library alias `{}` already exists", proposed.alias),
            )
            .with_detail("reason", "alias_exists")
            .with_detail("alias", proposed.alias.to_string())
            .with_detail("existing_library_id", existing.library_id.clone()));
        }
    }
    for existing in &state.libraries {
        let existing_tenant = existing.tenant_id_or_default();
        if existing.library_id == proposed.library_id {
            if existing_tenant != proposed.tenant {
                return Err(HubError::new(
                    "tenant_mismatch",
                    format!(
                        "Core serving library {} is already registered to tenant `{existing_tenant}`, not `{}`",
                        proposed.library_id, proposed.tenant
                    ),
                )
                .with_detail("reason", "tenant_mismatch")
                .with_detail("expected_tenant", proposed.tenant.to_string())
                .with_detail("actual_tenant", existing_tenant.to_string())
                .with_detail("existing_alias", existing.alias.clone())
                .with_detail("existing_tenant_id", existing_tenant.to_string()));
            }
            return Err(HubError::new(
                "conflict",
                format!(
                    "library {} is already registered as `{}`",
                    proposed.library_id, existing.alias
                ),
            )
            .with_detail("reason", "library_id_exists")
            .with_detail("alias", existing.alias.clone())
            .with_detail("library_id", proposed.library_id.to_string()));
        }
        if paths_match(
            Path::new(&existing.runtime_dir),
            Path::new(proposed.runtime_dir),
        ) {
            return Err(conflict_with_existing(
                "conflict",
                "runtime_dir_exists",
                format!(
                    "runtime directory {} is already registered as `{}`",
                    proposed.runtime_dir, existing.alias
                ),
                existing,
            ));
        }
        if paths_match(
            Path::new(&existing.library_dir),
            Path::new(proposed.library_dir),
        ) {
            return Err(conflict_with_existing(
                "conflict",
                "library_dir_exists",
                format!(
                    "library directory {} is already registered as `{}`",
                    proposed.library_dir, existing.alias
                ),
                existing,
            ));
        }
        if let (Some(new), Some(old)) = (proposed.data_address, existing.data_address.as_deref())
            && addresses_match(new, old)
        {
            return Err(conflict_with_existing(
                "conflict",
                "data_address_exists",
                format!(
                    "data address {new} is already registered as `{}`",
                    existing.alias
                ),
                existing,
            ));
        }
        if let (Some(new), Some(old)) = (proposed.admin_address, existing.admin_address.as_deref())
            && addresses_match(new, old)
        {
            return Err(conflict_with_existing(
                "conflict",
                "admin_address_exists",
                format!(
                    "admin address {new} is already registered as `{}`",
                    existing.alias
                ),
                existing,
            ));
        }
    }
    Ok(())
}

fn verify_remote_info(
    record: &LibraryRecord,
    info: &shiori_api::AdminServerInfo,
    label: &str,
) -> Result<(), HubError> {
    if !paths_match(
        Path::new(&record.library_dir),
        Path::new(&info.library_path),
    ) {
        return Err(HubError::new(
            "library_mismatch",
            format!(
                "{label} Core serves library {} but {} was requested",
                info.library_path, record.library_dir
            ),
        )
        .with_detail("expected_library_dir", record.library_dir.clone())
        .with_detail("served_library_dir", info.library_path.clone()));
    }
    if !paths_match(Path::new(&record.runtime_dir), Path::new(&info.runtime_dir)) {
        return Err(HubError::new(
            "library_mismatch",
            format!(
                "{label} Core runtime path {} does not match {}",
                info.runtime_dir, record.runtime_dir
            ),
        )
        .with_detail("expected_runtime_dir", record.runtime_dir.clone())
        .with_detail("served_runtime_dir", info.runtime_dir.clone()));
    }
    Ok(())
}

impl Hub {
    pub fn library_add(
        &self,
        alias: &str,
        library_dir: &str,
        runtime_dir: &str,
        name: Option<String>,
        weight: Option<f64>,
    ) -> Result<LibraryAddResult, HubError> {
        self.library_add_with_options(
            alias,
            library_dir,
            runtime_dir,
            name,
            weight,
            &LibraryTransportOptions::default(),
        )
    }

    pub fn library_add_with_options(
        &self,
        alias: &str,
        library_dir: &str,
        runtime_dir: &str,
        name: Option<String>,
        weight: Option<f64>,
        transport: &LibraryTransportOptions,
    ) -> Result<LibraryAddResult, HubError> {
        let alias = validate_alias(alias)?;
        let transport = validate_transport_options(transport)?;
        let has_remote = transport.data_address.is_some() || transport.admin_address.is_some();
        let library_dir = absolute_dir(library_dir, "library_dir", !has_remote)?;
        let runtime_dir = absolute_dir(runtime_dir, "runtime_dir", !has_remote)?;
        let weight = validate_weight(weight.unwrap_or(1.0))?;
        if let Some(name) = &name {
            validate_name(name)?;
        }
        let tenant = self.tenant_id.clone();
        let provisional = LibraryRecord {
            alias: alias.clone(),
            library_id: String::new(),
            library_dir: library_dir.to_string_lossy().into_owned(),
            runtime_dir: runtime_dir.to_string_lossy().into_owned(),
            tenant_id: tenant.clone(),
            name: name.clone(),
            weight,
            added_at: now_rfc3339(),
            data_address: transport.data_address.clone(),
            admin_address: transport.admin_address.clone(),
            admin_token_env: transport.admin_token_env.clone(),
            admin_token_file: transport.admin_token_file.clone(),
        };
        let mut client = connect_admin_record(&provisional).map_err(|error| {
            if error.code == "admin_token_unavailable" {
                error
            } else {
                HubError::new(
                    "library_offline",
                    format!(
                        "failed to connect to Core at {}: {}",
                        provisional.runtime_dir, error.message
                    ),
                )
                .with_detail("runtime_dir", provisional.runtime_dir.clone())
            }
        })?;
        let info = client.admin_server_info().map_err(|error| {
            HubError::new(
                "library_offline",
                format!(
                    "failed to query Core at {}: {error}",
                    provisional.runtime_dir
                ),
            )
            .with_detail("runtime_dir", provisional.runtime_dir.clone())
        })?;
        verify_remote_info(&provisional, &info, "requested")?;

        // Precheck conflicts and quota before binding the Core tenant so a
        // rejected registration has no side effects.
        let snapshot = self.load_state()?;
        if let Some(existing) = snapshot
            .libraries
            .iter()
            .find(|lib| lib.tenant_id_or_default() == tenant && lib.alias == alias)
        {
            return Err(HubError::new(
                "conflict",
                format!("library alias `{alias}` already exists"),
            )
            .with_detail("reason", "alias_exists")
            .with_detail("alias", alias)
            .with_detail("existing_library_id", existing.library_id.clone()));
        }
        if let Some(existing) = snapshot.libraries.iter().find(|lib| {
            lib.tenant_id_or_default() == tenant && lib.library_id == info.server.library_id
        }) {
            return Err(HubError::new(
                "conflict",
                format!(
                    "library {} is already registered as `{}`",
                    info.server.library_id, existing.alias
                ),
            )
            .with_detail("reason", "library_id_exists")
            .with_detail("alias", existing.alias.clone())
            .with_detail("library_id", info.server.library_id.clone()));
        }
        ensure_library_quota(&snapshot, &tenant)?;
        let proposed = RegistrationIdentity {
            alias: &alias,
            tenant: &tenant,
            library_id: &info.server.library_id,
            library_dir: &provisional.library_dir,
            runtime_dir: &provisional.runtime_dir,
            data_address: transport.data_address.as_deref(),
            admin_address: transport.admin_address.as_deref(),
        };
        check_registration_conflicts(&snapshot, &proposed)?;

        client
            .admin_tenant_ensure(
                &TenantEnsureParams {
                    tenant_id: tenant.clone(),
                },
                None,
            )
            .map_err(|error| map_tenant_ensure_error(&provisional, &tenant, error))?;

        let record = LibraryRecord {
            library_id: info.server.library_id.clone(),
            ..provisional
        };
        let info_after = client
            .admin_server_info()
            .map_err(|error| map_admin_call_error(&record, "admin.server.info", error))?;
        verify_remote_info(&record, &info_after, "requested")?;
        verify_admin_info(&record, &info_after)?;
        // Confirm the configured data transport belongs to the same Core
        // instance before persisting the registration.
        let _data = open_data_session(&record, &snapshot.principal)?;
        let stored = self.update_state(|state| {
            let proposed = RegistrationIdentity {
                alias: &record.alias,
                tenant: &tenant,
                library_id: &record.library_id,
                library_dir: &record.library_dir,
                runtime_dir: &record.runtime_dir,
                data_address: transport.data_address.as_deref(),
                admin_address: transport.admin_address.as_deref(),
            };
            check_registration_conflicts(state, &proposed)?;
            ensure_library_quota(state, &tenant)?;
            state.libraries.push(record.clone());
            let mut detail = json!({
                "alias": record.alias,
                "library_id": record.library_id,
                "library_dir": record.library_dir,
                "runtime_dir": record.runtime_dir,
                "tenant_id": record.tenant_id,
                "weight": record.weight,
            });
            if let Some(object) = detail.as_object_mut() {
                for (key, value) in record_auth_fields(&transport).as_object().unwrap() {
                    if !value.is_null() {
                        object.insert(key.clone(), value.clone());
                    }
                }
            }
            push_audit_for_tenant(state, &tenant, "library.add", detail);
            Ok(record.clone())
        })?;
        Ok(LibraryAddResult { library: stored })
    }

    pub fn library_list(&self) -> Result<LibraryListResult, HubError> {
        let state = self.load_state()?;
        let tenant = self.tenant_id.as_str();
        Ok(LibraryListResult {
            libraries: state
                .libraries
                .into_iter()
                .filter(|library| library.tenant_id_or_default() == tenant)
                .collect(),
        })
    }

    pub fn library_remove(&self, spec: &str) -> Result<LibraryRemoveResult, HubError> {
        let tenant = self.tenant_id.clone();
        self.update_state(|state| {
            let index = find_library_index_for_tenant(state, spec, &tenant)?;
            let referenced_by =
                crate::workspace::workspace_references_for_library(state, &state.libraries[index]);
            if !referenced_by.is_empty() {
                return Err(HubError::new(
                    "conflict",
                    format!(
                        "library `{}` is referenced by workspace(s): {}",
                        state.libraries[index].alias,
                        referenced_by.join(", ")
                    ),
                )
                .with_detail("reason", "workspace_reference")
                .with_detail("workspace_ids", json!(referenced_by))
                .with_detail("workspaces", json!(referenced_by))
                .with_detail("library_alias", state.libraries[index].alias.clone())
                .with_detail("library_id", state.libraries[index].library_id.clone()));
            }
            let removed = state.libraries.remove(index);
            push_audit_for_tenant(
                state,
                &tenant,
                "library.remove",
                json!({
                    "alias": removed.alias,
                    "library_id": removed.library_id,
                    "tenant_id": removed.tenant_id,
                }),
            );
            Ok(LibraryRemoveResult {
                alias: removed.alias,
                library_id: removed.library_id,
                removed: true,
            })
        })
    }

    pub fn library_probe(&self, alias: Option<&str>) -> Result<LibraryProbeListResult, HubError> {
        let state = self.load_state()?;
        let tenant = self.tenant_id.as_str();
        let targets: Vec<LibraryRecord> = match alias {
            Some(spec) => vec![resolve_library_for_tenant(&state, spec, tenant)?.clone()],
            None => state
                .libraries
                .iter()
                .filter(|library| library.tenant_id_or_default() == tenant)
                .cloned()
                .collect(),
        };
        let mut results = Vec::with_capacity(targets.len());
        for record in targets {
            results.push(probe_library_record(&record));
        }
        Ok(LibraryProbeListResult { libraries: results })
    }

    /// Hands a library over to a fresh Core (for example a restored copy) after
    /// verifying the old instance released write ownership and the new Core
    /// serves the same library identity and tenant.
    pub fn library_failover(
        &self,
        params: LibraryFailoverParams,
    ) -> Result<LibraryFailoverResult, HubError> {
        let alias = validate_alias(&params.alias)?;
        let transport = validate_transport_options(&LibraryTransportOptions {
            data_address: params.data_address.clone(),
            admin_address: params.admin_address.clone(),
            admin_token_env: params.admin_token_env.clone(),
            admin_token_file: params.admin_token_file.clone(),
        })?;
        let has_remote = transport.data_address.is_some() || transport.admin_address.is_some();
        let new_library_dir = absolute_dir(&params.library_dir, "library_dir", !has_remote)?;
        let new_runtime_dir = absolute_dir(&params.runtime_dir, "runtime_dir", !has_remote)?;
        if let Some(name) = &params.name {
            validate_name(name)?;
        }
        let new_weight = match params.weight {
            Some(weight) => Some(validate_weight(weight)?),
            None => None,
        };
        let timeout = Duration::from_secs(
            params
                .timeout_seconds
                .unwrap_or(DEFAULT_FAILOVER_TIMEOUT_SECONDS)
                .clamp(1, MAX_FAILOVER_TIMEOUT_SECONDS),
        );
        let tenant = self.tenant_id.clone();
        let state = self.load_state()?;
        let old = resolve_library_for_tenant(&state, &alias, &tenant)?.clone();
        let old_tenant = old.tenant_id_or_default().to_string();

        // 1. Release the old instance's write ownership (or confirm it is
        // already offline). Any failure here leaves the registration intact.
        let (old_online, shutdown_requested) = shutdown_old_core(&old, timeout)?;

        // 2. Verify the replacement Core.
        let new_record = LibraryRecord {
            alias: old.alias.clone(),
            library_id: old.library_id.clone(),
            library_dir: new_library_dir.to_string_lossy().into_owned(),
            runtime_dir: new_runtime_dir.to_string_lossy().into_owned(),
            tenant_id: old.tenant_id.clone(),
            name: params.name.clone().or_else(|| old.name.clone()),
            weight: new_weight.unwrap_or(old.weight),
            added_at: old.added_at.clone(),
            data_address: transport.data_address.clone(),
            admin_address: transport.admin_address.clone(),
            admin_token_env: transport.admin_token_env.clone(),
            admin_token_file: transport.admin_token_file.clone(),
        };
        let mut client = connect_admin_record(&new_record)?;
        let info = client
            .admin_server_info()
            .map_err(|error| map_admin_call_error(&new_record, "admin.server.info", error))?;
        if info.server.library_id != old.library_id {
            return Err(HubError::new(
                "library_mismatch",
                format!(
                    "replacement Core serves library {} but registration expects {}",
                    info.server.library_id, old.library_id
                ),
            )
            .with_detail("reason", "library_id_mismatch")
            .with_detail("expected_library_id", old.library_id.clone())
            .with_detail("served_library_id", info.server.library_id.clone()));
        }
        verify_remote_info(&new_record, &info, "replacement")?;
        if info.server.library_schema_version == 0
            || info.server.library_schema_version > LATEST_LIBRARY_SCHEMA_VERSION
        {
            return Err(HubError::new(
                "schema_unsupported",
                format!(
                    "replacement Core schema version {} is not supported (max {})",
                    info.server.library_schema_version, LATEST_LIBRARY_SCHEMA_VERSION
                ),
            )
            .with_detail("schema_version", info.server.library_schema_version)
            .with_detail("max_supported", LATEST_LIBRARY_SCHEMA_VERSION));
        }
        let core_tenant = client
            .admin_tenant_get()
            .map_err(|error| map_admin_call_error(&new_record, "admin.tenant.get", error))?;
        let actual_tenant = core_tenant.tenant_id.as_deref().unwrap_or("default");
        if actual_tenant != old_tenant.as_str() {
            return Err(HubError::new(
                "tenant_mismatch",
                format!(
                    "replacement Core tenant `{actual_tenant}` does not match registered tenant `{old_tenant}`"
                ),
            )
            .with_detail("reason", "tenant_mismatch")
            .with_detail("expected_tenant", old_tenant.clone())
            .with_detail(
                "actual_tenant",
                core_tenant
                    .tenant_id
                    .clone()
                    .unwrap_or_else(|| "default".to_string()),
            ));
        }
        verify_admin_info(&new_record, &info)?;
        // Confirm the data channel is reachable and scoped to the same library.
        let _data = open_data_session(&new_record, &state.principal)?;

        // 3. Publish the registration update atomically with an audit entry.
        let previous = old.clone();
        let updated = self.update_state(|state| {
            let index = find_library_index_for_tenant(state, &old.alias, &tenant)?;
            if state.libraries[index].library_id != old.library_id {
                return Err(
                    HubError::new("conflict", "library identity changed during failover")
                        .with_detail("reason", "concurrent_update"),
                );
            }
            if state.libraries[index] != old {
                return Err(HubError::new(
                    "conflict",
                    "library registration changed during failover",
                )
                .with_detail("reason", "concurrent_update"));
            }
            state.libraries[index] = new_record.clone();
            let at = now_rfc3339();
            push_audit_for_tenant(
                state,
                &tenant,
                "library.failover",
                json!({
                    "alias": new_record.alias,
                    "library_id": new_record.library_id,
                    "tenant": new_record.tenant_id,
                    "tenant_id": new_record.tenant_id,
                    "old": previous,
                    "new": new_record,
                    "old_online": old_online,
                    "shutdown_requested": shutdown_requested,
                    "at": at,
                }),
            );
            Ok(new_record.clone())
        })?;
        Ok(LibraryFailoverResult {
            library: updated,
            previous,
            old_online,
            shutdown_requested,
        })
    }
}

fn map_admin_call_error(
    record: &LibraryRecord,
    context: &str,
    error: shiori_api::ClientError,
) -> HubError {
    crate::error::core_client_error(&record.alias, &record.library_id, context, error)
}

fn map_tenant_ensure_error(
    record: &LibraryRecord,
    expected_tenant: &str,
    error: ClientError,
) -> HubError {
    match error {
        ClientError::Api(api)
            if api.code == shiori_api::ErrorCode::Conflict
                && api.details.get("reason").and_then(Value::as_str) == Some("tenant_mismatch") =>
        {
            let actual = api
                .details
                .get("existing")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            HubError::new(
                "tenant_mismatch",
                format!(
                    "Core at {} belongs to tenant `{actual}`, not `{expected_tenant}`",
                    record.runtime_dir
                ),
            )
            .with_detail("reason", "tenant_mismatch")
            .with_detail("expected_tenant", expected_tenant.to_string())
            .with_detail("actual_tenant", actual.to_string())
            .with_detail("library_alias", record.alias.clone())
            .with_detail("library_id", record.library_id.clone())
        }
        other => map_admin_call_error(record, "admin.tenant.ensure", other),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LockProof {
    Released,
    Held,
    Unverified(String),
}

/// Proves whether the local library write lock can be exclusively acquired.
/// Missing directories, missing lock files and I/O errors are unverified, not
/// released: failover must never race an instance whose ownership is unknown.
fn probe_library_lock(library: &Path) -> LockProof {
    if !library.is_dir() {
        return LockProof::Unverified(format!(
            "library directory {} is not visible",
            library.display()
        ));
    }
    let path = library.join("core.lock");
    let file = match fs::OpenOptions::new().read(true).write(true).open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return LockProof::Unverified("core.lock is missing".to_string());
        }
        Err(error) => {
            return LockProof::Unverified(format!("failed to open core.lock: {error}"));
        }
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            LockProof::Released
        }
        Err(std::fs::TryLockError::WouldBlock) => LockProof::Held,
        Err(std::fs::TryLockError::Error(error)) => {
            LockProof::Unverified(format!("failed to probe core.lock: {error}"))
        }
    }
}

fn write_ownership_unverified(old: &LibraryRecord, detail: impl Into<String>) -> HubError {
    HubError::new(
        "write_ownership_unverified",
        "old Core write ownership could not be verified; refusing failover",
    )
    .with_detail("reason", "write_ownership_unverified")
    .with_detail("library_alias", old.alias.clone())
    .with_detail("library_id", old.library_id.clone())
    .with_detail("detail", detail.into())
}

fn old_core_still_online_error(old: &LibraryRecord) -> HubError {
    HubError::new(
        "conflict",
        "old Core did not release write ownership before timeout",
    )
    .with_detail("reason", "old_core_still_online")
    .with_detail("library_alias", old.alias.clone())
    .with_detail("library_id", old.library_id.clone())
}

fn connect_outcome(error: &HubError) -> Option<&str> {
    error.details.get("connect_outcome").and_then(Value::as_str)
}

fn endpoint_definitely_down(error: &HubError) -> bool {
    error.code == "library_offline"
        && matches!(
            connect_outcome(error),
            Some("connection_refused" | "endpoint_missing")
        )
}

fn wait_lock_released(old: &LibraryRecord, deadline: Instant) -> Result<(), HubError> {
    loop {
        match probe_library_lock(Path::new(&old.library_dir)) {
            LockProof::Released => return Ok(()),
            LockProof::Unverified(reason) => {
                return Err(write_ownership_unverified(old, reason));
            }
            LockProof::Held => {
                if Instant::now() >= deadline {
                    return Err(old_core_still_online_error(old));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }
}

fn wait_endpoint_and_lock_released(old: &LibraryRecord, timeout: Duration) -> Result<(), HubError> {
    let deadline = Instant::now() + timeout;
    loop {
        let outcome = match probe_admin(old) {
            Ok(_) => "online".to_string(),
            Err(error) if endpoint_definitely_down(&error) => {
                return wait_lock_released(old, deadline);
            }
            Err(error) => connect_outcome(&error)
                .unwrap_or(error.code.as_str())
                .to_string(),
        };
        if Instant::now() >= deadline {
            return Err(write_ownership_unverified(
                old,
                format!(
                    "old Core endpoint did not report a refused connection before timeout (last outcome: {outcome})"
                ),
            ));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn shutdown_old_core(old: &LibraryRecord, timeout: Duration) -> Result<(bool, bool), HubError> {
    if !Path::new(&old.library_dir).is_dir() {
        return Err(write_ownership_unverified(
            old,
            "library directory is not visible; cannot verify core.lock release",
        ));
    }
    match probe_admin(old) {
        Ok((mut client, info)) => {
            verify_admin_info(old, &info)?;
            client.admin_shutdown().map_err(|error| {
                HubError::new("conflict", format!("failed to shut down old Core: {error}"))
                    .with_detail("reason", "old_core_shutdown_failed")
                    .with_detail("library_alias", old.alias.clone())
                    .with_detail("library_id", old.library_id.clone())
            })?;
            wait_endpoint_and_lock_released(old, timeout)?;
            Ok((true, true))
        }
        Err(error) if error.code == "admin_token_unavailable" => Err(error),
        Err(error) if endpoint_definitely_down(&error) => {
            let deadline = Instant::now() + timeout;
            wait_lock_released(old, deadline)?;
            Ok((false, false))
        }
        Err(error) => Err(write_ownership_unverified(
            old,
            format!(
                "old Core endpoint could not be verified as stopped: {} ({})",
                error.message,
                connect_outcome(&error).unwrap_or(error.code.as_str())
            ),
        )),
    }
}

pub fn find_library_index(state: &HubState, spec: &str) -> Result<usize, HubError> {
    if let Some(index) = state.libraries.iter().position(|lib| lib.alias == spec) {
        return Ok(index);
    }
    if let Some(index) = state
        .libraries
        .iter()
        .position(|lib| lib.library_id == spec)
    {
        return Ok(index);
    }
    Err(HubError::new(
        "unknown_library",
        format!("library `{spec}` is not registered"),
    )
    .with_detail("library", spec)
    .with_detail(
        "available",
        state
            .libraries
            .iter()
            .map(|lib| lib.alias.clone())
            .collect::<Vec<_>>(),
    ))
}

pub fn find_library_index_for_tenant(
    state: &HubState,
    spec: &str,
    tenant: &str,
) -> Result<usize, HubError> {
    if let Some(index) = state.libraries.iter().position(|lib| {
        lib.tenant_id_or_default() == tenant && (lib.alias == spec || lib.library_id == spec)
    }) {
        return Ok(index);
    }
    if state.libraries.iter().any(|lib| {
        lib.tenant_id_or_default() != tenant && (lib.alias == spec || lib.library_id == spec)
    }) {
        return Err(HubError::new(
            "out_of_scope",
            "library is not registered in the current tenant",
        )
        .with_detail("reason", "tenant_mismatch")
        .with_detail("library", spec)
        .with_detail("tenant_id", tenant.to_string()));
    }
    Err(HubError::new(
        "unknown_library",
        format!("library `{spec}` is not registered"),
    )
    .with_detail("library", spec)
    .with_detail(
        "available",
        state
            .libraries
            .iter()
            .filter(|lib| lib.tenant_id_or_default() == tenant)
            .map(|lib| lib.alias.clone())
            .collect::<Vec<_>>(),
    ))
}

pub fn resolve_library<'a>(state: &'a HubState, spec: &str) -> Result<&'a LibraryRecord, HubError> {
    find_library_index(state, spec).map(|index| &state.libraries[index])
}

pub fn resolve_library_for_tenant<'a>(
    state: &'a HubState,
    spec: &str,
    tenant: &str,
) -> Result<&'a LibraryRecord, HubError> {
    find_library_index_for_tenant(state, spec, tenant).map(|index| &state.libraries[index])
}

pub fn library_ref(record: &LibraryRecord) -> LibraryRef {
    LibraryRef::from(record)
}

pub fn probe_library_record(record: &LibraryRecord) -> LibraryProbeResult {
    match probe_admin(record) {
        Ok((_client, info)) => {
            let mismatch = verify_admin_info(record, &info).err();
            let matches = mismatch.is_none();
            LibraryProbeResult {
                alias: record.alias.clone(),
                library_id: record.library_id.clone(),
                online: true,
                library_path: info.library_path.clone(),
                runtime_dir: info.runtime_dir.clone(),
                served_library_id: Some(info.server.library_id.clone()),
                schema_version: Some(info.server.library_schema_version),
                server: Some(info.server.clone()),
                matches_registration: Some(matches),
                error_code: mismatch.as_ref().map(|error| error.code.clone()),
                error: mismatch.map(|error| error.message),
            }
        }
        Err(error) => LibraryProbeResult {
            alias: record.alias.clone(),
            library_id: record.library_id.clone(),
            online: false,
            library_path: record.library_dir.clone(),
            runtime_dir: record.runtime_dir.clone(),
            served_library_id: None,
            schema_version: None,
            server: None,
            matches_registration: None,
            error_code: Some(error.code.clone()),
            error: Some(error.message.clone()),
        },
    }
}

pub fn parse_library_refs(record: &LibraryRecord) -> Value {
    json!(LibraryRef::from(record))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(
        alias: &str,
        tenant: &str,
        library_id: &str,
        library_dir: &str,
        runtime_dir: &str,
        data_address: Option<&str>,
        admin_address: Option<&str>,
    ) -> LibraryRecord {
        LibraryRecord {
            alias: alias.to_string(),
            library_id: library_id.to_string(),
            library_dir: library_dir.to_string(),
            runtime_dir: runtime_dir.to_string(),
            tenant_id: tenant.to_string(),
            name: None,
            weight: 1.0,
            added_at: "2026-12-24T00:00:00Z".to_string(),
            data_address: data_address.map(str::to_string),
            admin_address: admin_address.map(str::to_string),
            admin_token_env: None,
            admin_token_file: None,
        }
    }

    fn proposed<'a>(
        alias: &'a str,
        tenant: &'a str,
        library_id: &'a str,
        library_dir: &'a str,
        runtime_dir: &'a str,
        data_address: Option<&'a str>,
        admin_address: Option<&'a str>,
    ) -> RegistrationIdentity<'a> {
        RegistrationIdentity {
            alias,
            tenant,
            library_id,
            library_dir,
            runtime_dir,
            data_address,
            admin_address,
        }
    }

    #[test]
    fn registration_conflicts_reject_cross_tenant_and_cross_alias_duplicates() {
        let mut state = HubState::default();
        state.libraries.push(record(
            "main",
            "alpha",
            "lib-alpha",
            "/data/alpha/library",
            "/run/alpha",
            Some("127.0.0.1:41000"),
            Some("127.0.0.1:41001"),
        ));

        // Same alias in another tenant is fine when identity differs.
        check_registration_conflicts(
            &state,
            &proposed(
                "main",
                "beta",
                "lib-beta",
                "/data/beta/library",
                "/run/beta",
                Some("127.0.0.1:42000"),
                Some("127.0.0.1:42001"),
            ),
        )
        .expect("distinct tenant identity");

        for (label, proposal, reason) in [
            (
                "same library id other tenant",
                proposed(
                    "other",
                    "beta",
                    "lib-alpha",
                    "/data/beta/library",
                    "/run/beta",
                    None,
                    None,
                ),
                "tenant_mismatch",
            ),
            (
                "same runtime dir other alias",
                proposed(
                    "other",
                    "alpha",
                    "lib-other",
                    "/data/other/library",
                    "/run/alpha",
                    None,
                    None,
                ),
                "runtime_dir_exists",
            ),
            (
                "same library dir other tenant",
                proposed(
                    "other",
                    "beta",
                    "lib-other",
                    "/data/alpha/library",
                    "/run/other",
                    None,
                    None,
                ),
                "library_dir_exists",
            ),
            (
                "same data endpoint",
                proposed(
                    "other",
                    "beta",
                    "lib-other",
                    "/data/other/library",
                    "/run/other",
                    Some("127.0.0.1:41000"),
                    None,
                ),
                "data_address_exists",
            ),
            (
                "same admin endpoint",
                proposed(
                    "other",
                    "beta",
                    "lib-other",
                    "/data/other/library",
                    "/run/other",
                    None,
                    Some("127.0.0.1:41001"),
                ),
                "admin_address_exists",
            ),
            (
                "same alias same tenant",
                proposed(
                    "main",
                    "alpha",
                    "lib-other",
                    "/data/other/library",
                    "/run/other",
                    None,
                    None,
                ),
                "alias_exists",
            ),
        ] {
            let error = check_registration_conflicts(&state, &proposal).expect_err(label);
            assert_eq!(error.details["reason"], json!(reason), "{label}: {error:?}");
        }
    }
}
