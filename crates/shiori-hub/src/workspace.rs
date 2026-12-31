//! Workspace control plane: tenant-scoped saved groupings of registered
//! libraries with identity snapshots, validation and live status probing.
//!
//! A workspace never owns storage or sessions; it only records which library
//! identities (alias + library_id) belong together so MCP and CLI callers can
//! address a stable set of libraries. Membership is validated against the
//! current tenant registrations on every write and referenced libraries cannot
//! be removed from the hub.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shiori_api::ServerInfo;

use crate::Hub;
use crate::error::{HubError, core_client_error};
use crate::library::resolve_library_for_tenant;
use crate::state::{HubState, LibraryRecord, now_rfc3339, push_audit_for_tenant};

pub const MAX_WORKSPACE_ID_CHARS: usize = 64;
pub const MAX_WORKSPACE_NAME_CHARS: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceLibrary {
    pub library_alias: String,
    pub library_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceRecord {
    pub id: String,
    pub name: String,
    #[serde(default = "crate::state::default_tenant_id")]
    pub tenant_id: String,
    pub libraries: Vec<WorkspaceLibrary>,
    pub default_library: String,
    pub created_at: String,
    pub updated_at: String,
}

impl WorkspaceRecord {
    pub fn tenant_id_or_default(&self) -> &str {
        if self.tenant_id.is_empty() {
            "default"
        } else {
            &self.tenant_id
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkspaceCreateParams {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub libraries: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_library: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkspaceUpdateParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub libraries: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_library: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceListResult {
    pub workspaces: Vec<WorkspaceRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceGetResult {
    pub workspace: WorkspaceRecord,
}

pub type WorkspaceCreateResult = WorkspaceGetResult;
pub type WorkspaceUpdateResult = WorkspaceGetResult;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceDeleteResult {
    pub workspace_id: String,
    pub deleted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceLibraryStatus {
    pub alias: String,
    pub library_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub default: bool,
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
pub struct WorkspaceStatusResult {
    pub workspace_id: String,
    pub name: String,
    pub tenant_id: String,
    pub default_library: String,
    pub libraries: Vec<WorkspaceLibraryStatus>,
}

fn invalid_request(field: &str, reason: &str, message: impl Into<String>) -> HubError {
    HubError::new("invalid_request", message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

pub fn validate_workspace_id(raw: &str) -> Result<String, HubError> {
    let valid = !raw.is_empty()
        && raw.chars().count() <= MAX_WORKSPACE_ID_CHARS
        && raw
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'));
    if !valid {
        return Err(invalid_request(
            "id",
            "invalid_workspace_id",
            "workspace id must be 1-64 characters of A-Za-z0-9._-",
        )
        .with_detail("workspace_id", raw));
    }
    Ok(raw.to_string())
}

fn validate_workspace_name(raw: &str) -> Result<String, HubError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_WORKSPACE_NAME_CHARS {
        return Err(invalid_request(
            "name",
            "invalid_value",
            "workspace name must be 1-120 characters after trimming",
        ));
    }
    Ok(trimmed.to_string())
}

fn empty_libraries_error() -> HubError {
    invalid_request(
        "libraries",
        "empty_libraries",
        "workspace must reference at least one library",
    )
}

fn resolve_workspace_members(
    state: &HubState,
    tenant: &str,
    specs: &[String],
) -> Result<Vec<WorkspaceLibrary>, HubError> {
    if specs.is_empty() {
        return Err(empty_libraries_error());
    }
    let mut members = Vec::with_capacity(specs.len());
    let mut seen = BTreeSet::new();
    let mut seen_aliases = BTreeSet::new();
    for raw in specs {
        let spec = raw.trim();
        if spec.is_empty() {
            return Err(invalid_request(
                "libraries",
                "invalid_library_spec",
                "library spec must not be empty",
            ));
        }
        let record = resolve_library_for_tenant(state, spec, tenant)?;
        if !seen.insert(record.library_id.clone()) || !seen_aliases.insert(record.alias.clone()) {
            return Err(invalid_request(
                "libraries",
                "duplicate_library",
                format!("library `{}` is listed more than once", record.alias),
            )
            .with_detail("library_alias", record.alias.clone())
            .with_detail("library_id", record.library_id.clone()));
        }
        members.push(WorkspaceLibrary {
            library_alias: record.alias.clone(),
            library_id: record.library_id.clone(),
        });
    }
    Ok(members)
}

fn validate_member_snapshots(
    state: &HubState,
    tenant: &str,
    members: &[WorkspaceLibrary],
) -> Result<Vec<WorkspaceLibrary>, HubError> {
    if members.is_empty() {
        return Err(empty_libraries_error());
    }
    let mut validated = Vec::with_capacity(members.len());
    let mut seen = BTreeSet::new();
    let mut seen_aliases = BTreeSet::new();
    for member in members {
        if !seen.insert(member.library_id.clone())
            || !seen_aliases.insert(member.library_alias.clone())
        {
            return Err(invalid_request(
                "libraries",
                "duplicate_library",
                format!(
                    "library `{}` is listed more than once",
                    member.library_alias
                ),
            )
            .with_detail("library_alias", member.library_alias.clone())
            .with_detail("library_id", member.library_id.clone()));
        }
        let record = state
            .libraries
            .iter()
            .find(|library| {
                library.tenant_id_or_default() == tenant && library.library_id == member.library_id
            })
            .ok_or_else(|| {
                HubError::new(
                    "library_mismatch",
                    format!(
                        "workspace library {} ({}) is no longer registered in tenant `{tenant}`",
                        member.library_alias, member.library_id
                    ),
                )
                .with_detail("reason", "workspace_library_missing")
                .with_detail("library_alias", member.library_alias.clone())
                .with_detail("library_id", member.library_id.clone())
            })?;
        if record.alias != member.library_alias {
            return Err(HubError::new(
                "library_mismatch",
                format!(
                    "workspace snapshot alias `{}` does not match registered alias `{}` for library {}",
                    member.library_alias, record.alias, member.library_id
                ),
            )
            .with_detail("reason", "workspace_library_alias_changed")
            .with_detail("expected_alias", member.library_alias.clone())
            .with_detail("actual_alias", record.alias.clone())
            .with_detail("library_id", member.library_id.clone()));
        }
        validated.push(member.clone());
    }
    Ok(validated)
}

fn resolve_default_library(members: &[WorkspaceLibrary], spec: &str) -> Result<String, HubError> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(invalid_request(
            "default_library",
            "invalid_value",
            "default_library must not be empty",
        ));
    }
    members
        .iter()
        .find(|member| member.library_alias == trimmed || member.library_id == trimmed)
        .map(|member| member.library_alias.clone())
        .ok_or_else(|| {
            invalid_request(
                "default_library",
                "default_library_not_member",
                format!("default library `{spec}` is not part of the workspace"),
            )
            .with_detail("default_library", spec.to_string())
            .with_detail(
                "libraries",
                members
                    .iter()
                    .map(|member| member.library_alias.clone())
                    .collect::<Vec<_>>(),
            )
        })
}

pub(crate) fn find_workspace_index(
    state: &HubState,
    tenant: &str,
    workspace_id: &str,
) -> Result<usize, HubError> {
    state
        .workspaces
        .iter()
        .position(|workspace| {
            workspace.tenant_id_or_default() == tenant && workspace.id == workspace_id
        })
        .ok_or_else(|| {
            HubError::new(
                "not_found",
                format!("workspace `{workspace_id}` was not found"),
            )
            .with_detail("reason", "workspace_not_found")
            .with_detail("workspace_id", workspace_id.to_string())
            .with_detail("tenant_id", tenant.to_string())
        })
}

fn audit_detail(workspace: &WorkspaceRecord) -> Value {
    json!({
        "workspace_id": workspace.id,
        "tenant_id": workspace.tenant_id,
        "name": workspace.name,
        "default_library": workspace.default_library,
        "libraries": workspace.libraries,
        "at": now_rfc3339(),
    })
}

/// Workspace ids that still reference the library (by library_id or same-tenant
/// alias + library_id snapshot). Used to block `library remove` while a
/// workspace depends on the registration.
pub(crate) fn workspace_references_for_library(
    state: &HubState,
    library: &LibraryRecord,
) -> Vec<String> {
    let tenant = library.tenant_id_or_default();
    let mut ids: Vec<String> = state
        .workspaces
        .iter()
        .filter(|workspace| {
            workspace.tenant_id_or_default() == tenant
                && workspace.libraries.iter().any(|member| {
                    member.library_id == library.library_id
                        || (member.library_alias == library.alias
                            && member.library_id == library.library_id)
                })
        })
        .map(|workspace| workspace.id.clone())
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

impl Hub {
    pub fn workspace_list(&self) -> Result<WorkspaceListResult, HubError> {
        let state = self.load_state()?;
        let tenant = self.tenant_id.as_str();
        let mut workspaces: Vec<WorkspaceRecord> = state
            .workspaces
            .into_iter()
            .filter(|workspace| workspace.tenant_id_or_default() == tenant)
            .collect();
        workspaces.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(WorkspaceListResult { workspaces })
    }

    pub fn workspace_get(&self, workspace_id: &str) -> Result<WorkspaceGetResult, HubError> {
        let workspace_id = validate_workspace_id(workspace_id)?;
        let state = self.load_state()?;
        let index = find_workspace_index(&state, &self.tenant_id, &workspace_id)?;
        Ok(WorkspaceGetResult {
            workspace: state.workspaces[index].clone(),
        })
    }

    pub fn workspace_create(
        &self,
        params: WorkspaceCreateParams,
    ) -> Result<WorkspaceCreateResult, HubError> {
        let id = validate_workspace_id(&params.id)?;
        let name = match &params.name {
            Some(raw) => validate_workspace_name(raw)?,
            None => id.clone(),
        };
        if params.libraries.is_empty() {
            return Err(empty_libraries_error());
        }
        let tenant = self.tenant_id.clone();
        let library_specs = params.libraries;
        let default_spec = params.default_library;
        self.update_state(move |state| {
            if state
                .workspaces
                .iter()
                .any(|workspace| workspace.tenant_id_or_default() == tenant && workspace.id == id)
            {
                return Err(
                    HubError::new("conflict", format!("workspace `{id}` already exists"))
                        .with_detail("reason", "workspace_exists")
                        .with_detail("workspace_id", id.clone()),
                );
            }
            let members = resolve_workspace_members(state, &tenant, &library_specs)?;
            let default_library = match &default_spec {
                Some(spec) => resolve_default_library(&members, spec)?,
                None => members[0].library_alias.clone(),
            };
            let now = now_rfc3339();
            let record = WorkspaceRecord {
                id: id.clone(),
                name: name.clone(),
                tenant_id: tenant.clone(),
                libraries: members,
                default_library,
                created_at: now.clone(),
                updated_at: now,
            };
            state.workspaces.push(record.clone());
            push_audit_for_tenant(state, &tenant, "workspace.created", audit_detail(&record));
            Ok(WorkspaceGetResult { workspace: record })
        })
    }

    pub fn workspace_update(
        &self,
        workspace_id: &str,
        params: WorkspaceUpdateParams,
    ) -> Result<WorkspaceUpdateResult, HubError> {
        let workspace_id = validate_workspace_id(workspace_id)?;
        let name = match &params.name {
            Some(raw) => Some(validate_workspace_name(raw)?),
            None => None,
        };
        if let Some(libraries) = &params.libraries
            && libraries.is_empty()
        {
            return Err(empty_libraries_error());
        }
        let tenant = self.tenant_id.clone();
        let library_specs = params.libraries;
        let default_spec = params.default_library;
        self.update_state(move |state| {
            let index = find_workspace_index(state, &tenant, &workspace_id)?;
            let existing = state.workspaces[index].clone();
            let members = match &library_specs {
                Some(specs) => resolve_workspace_members(state, &tenant, specs)?,
                None => validate_member_snapshots(state, &tenant, &existing.libraries)?,
            };
            let default_candidate = default_spec
                .as_deref()
                .unwrap_or(existing.default_library.as_str());
            let default_library = resolve_default_library(&members, default_candidate)?;
            let updated = WorkspaceRecord {
                id: existing.id.clone(),
                name: name.clone().unwrap_or_else(|| existing.name.clone()),
                tenant_id: existing.tenant_id.clone(),
                libraries: members,
                default_library,
                created_at: existing.created_at.clone(),
                updated_at: now_rfc3339(),
            };
            state.workspaces[index] = updated.clone();
            push_audit_for_tenant(state, &tenant, "workspace.updated", audit_detail(&updated));
            Ok(WorkspaceGetResult { workspace: updated })
        })
    }

    pub fn workspace_delete(&self, workspace_id: &str) -> Result<WorkspaceDeleteResult, HubError> {
        let workspace_id = validate_workspace_id(workspace_id)?;
        let tenant = self.tenant_id.clone();
        self.update_state(move |state| {
            let index = find_workspace_index(state, &tenant, &workspace_id)?;
            let removed = state.workspaces.remove(index);
            push_audit_for_tenant(state, &tenant, "workspace.deleted", audit_detail(&removed));
            Ok(WorkspaceDeleteResult {
                workspace_id: removed.id,
                deleted: true,
            })
        })
    }

    /// Probes every member library of the workspace without mutating hub state.
    pub fn workspace_status(&self, workspace_id: &str) -> Result<WorkspaceStatusResult, HubError> {
        let workspace_id = validate_workspace_id(workspace_id)?;
        let state = self.load_state()?;
        let tenant = self.tenant_id.as_str();
        let index = find_workspace_index(&state, tenant, &workspace_id)?;
        let workspace = state.workspaces[index].clone();
        let mut libraries = Vec::with_capacity(workspace.libraries.len());
        for member in &workspace.libraries {
            let default = member.library_alias == workspace.default_library;
            let current = state.libraries.iter().find(|library| {
                library.tenant_id_or_default() == tenant && library.library_id == member.library_id
            });
            let status = match current {
                None => WorkspaceLibraryStatus {
                    alias: member.library_alias.clone(),
                    library_id: member.library_id.clone(),
                    name: None,
                    default,
                    online: false,
                    library_path: String::new(),
                    runtime_dir: String::new(),
                    served_library_id: None,
                    schema_version: None,
                    server: None,
                    matches_registration: Some(false),
                    error_code: Some("library_mismatch".to_string()),
                    error: Some(format!(
                        "library {} is no longer registered for tenant `{tenant}`",
                        member.library_id
                    )),
                },
                Some(record) if record.alias != member.library_alias => WorkspaceLibraryStatus {
                    alias: member.library_alias.clone(),
                    library_id: member.library_id.clone(),
                    name: record.name.clone(),
                    default,
                    online: false,
                    library_path: record.library_dir.clone(),
                    runtime_dir: record.runtime_dir.clone(),
                    served_library_id: None,
                    schema_version: None,
                    server: None,
                    matches_registration: Some(false),
                    error_code: Some("library_mismatch".to_string()),
                    error: Some(format!(
                        "workspace snapshot alias `{}` does not match registered alias `{}`",
                        member.library_alias, record.alias
                    )),
                },
                Some(record) => {
                    // Workspace status must not read admin tokens; probe through
                    // the local data-only read session instead.
                    let offline = |error_code: String, error: String| WorkspaceLibraryStatus {
                        alias: member.library_alias.clone(),
                        library_id: member.library_id.clone(),
                        name: record.name.clone(),
                        default,
                        online: false,
                        library_path: record.library_dir.clone(),
                        runtime_dir: record.runtime_dir.clone(),
                        served_library_id: None,
                        schema_version: None,
                        server: None,
                        matches_registration: None,
                        error_code: Some(error_code),
                        error: Some(error),
                    };
                    match crate::session::open_data_only_session(record, &state.principal) {
                        Ok(mut client) => match client.server_info() {
                            Ok(server) => {
                                let matches = server.library_id == record.library_id;
                                let (error_code, error) = if matches {
                                    (None, None)
                                } else {
                                    (
                                        Some("library_mismatch".to_string()),
                                        Some(format!(
                                            "data channel serves library {} but registration expects {}",
                                            server.library_id, record.library_id
                                        )),
                                    )
                                };
                                WorkspaceLibraryStatus {
                                    alias: member.library_alias.clone(),
                                    library_id: member.library_id.clone(),
                                    name: record.name.clone(),
                                    default,
                                    online: true,
                                    library_path: record.library_dir.clone(),
                                    runtime_dir: record.runtime_dir.clone(),
                                    served_library_id: Some(server.library_id.clone()),
                                    schema_version: Some(server.library_schema_version),
                                    server: Some(server),
                                    matches_registration: Some(matches),
                                    error_code,
                                    error,
                                }
                            }
                            Err(error) => {
                                let mapped = core_client_error(
                                    &record.alias,
                                    &record.library_id,
                                    "server.info",
                                    error,
                                );
                                offline(mapped.code.clone(), mapped.message.clone())
                            }
                        },
                        Err(error) => offline(error.code.clone(), error.message.clone()),
                    }
                }
            };
            libraries.push(status);
        }
        Ok(WorkspaceStatusResult {
            workspace_id: workspace.id,
            name: workspace.name,
            tenant_id: workspace.tenant_id,
            default_library: workspace.default_library,
            libraries,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::LibraryRecord;
    use serde_json::json;

    fn library_record(alias: &str, tenant: &str, library_id: &str) -> LibraryRecord {
        LibraryRecord {
            alias: alias.to_string(),
            library_id: library_id.to_string(),
            library_dir: format!("/tmp/{library_id}/library"),
            runtime_dir: format!("/tmp/{library_id}/runtime"),
            tenant_id: tenant.to_string(),
            name: None,
            weight: 1.0,
            added_at: "2026-12-24T00:00:00Z".to_string(),
            data_address: None,
            admin_address: None,
            admin_token_env: None,
            admin_token_file: None,
        }
    }

    fn hub_with_libraries(tenant: &str) -> (tempfile::TempDir, Hub) {
        let tmp = tempfile::tempdir().expect("tmp");
        let hub = Hub::with_tenant(tmp.path().join("hub"), tenant);
        let mut state = HubState::default();
        state
            .libraries
            .push(library_record("main", "alpha", "lib-alpha-main"));
        state
            .libraries
            .push(library_record("extra", "alpha", "lib-alpha-extra"));
        state
            .libraries
            .push(library_record("beta-main", "beta", "lib-beta-main"));
        hub.save_state(&mut state).expect("save state");
        (tmp, hub)
    }

    #[test]
    fn workspace_crud_validates_membership_and_preserves_timestamps() {
        let (_tmp, hub) = hub_with_libraries("alpha");
        let created = hub
            .workspace_create(WorkspaceCreateParams {
                id: "ws-1".to_string(),
                name: Some("  Main pair  ".to_string()),
                libraries: vec!["main".to_string(), "lib-alpha-extra".to_string()],
                default_library: None,
            })
            .expect("create");
        assert_eq!(created.workspace.name, "Main pair");
        assert_eq!(created.workspace.tenant_id, "alpha");
        assert_eq!(created.workspace.default_library, "main");
        assert_eq!(
            created.workspace.libraries,
            vec![
                WorkspaceLibrary {
                    library_alias: "main".to_string(),
                    library_id: "lib-alpha-main".to_string(),
                },
                WorkspaceLibrary {
                    library_alias: "extra".to_string(),
                    library_id: "lib-alpha-extra".to_string(),
                },
            ]
        );
        let created_at = created.workspace.created_at.clone();

        let updated = hub
            .workspace_update(
                "ws-1",
                WorkspaceUpdateParams {
                    name: Some("Renamed".to_string()),
                    libraries: Some(vec!["extra".to_string()]),
                    default_library: Some("extra".to_string()),
                },
            )
            .expect("update");
        assert_eq!(updated.workspace.name, "Renamed");
        assert_eq!(updated.workspace.created_at, created_at);
        assert_eq!(updated.workspace.default_library, "extra");
        assert_eq!(updated.workspace.libraries.len(), 1);

        let listed = hub.workspace_list().expect("list");
        assert_eq!(listed.workspaces.len(), 1);
        assert_eq!(
            hub.workspace_get("ws-1").expect("get").workspace,
            updated.workspace
        );

        let deleted = hub.workspace_delete("ws-1").expect("delete");
        assert!(deleted.deleted);
        assert_eq!(deleted.workspace_id, "ws-1");
        let error = hub.workspace_get("ws-1").expect_err("missing");
        assert_eq!(error.code, "not_found");
        assert_eq!(error.details["reason"], json!("workspace_not_found"));
        assert!(hub.workspace_list().expect("list").workspaces.is_empty());
    }

    #[test]
    fn workspace_validation_rejects_bad_ids_names_members_and_defaults() {
        let (_tmp, hub) = hub_with_libraries("alpha");
        let bad_id = hub
            .workspace_create(WorkspaceCreateParams {
                id: "bad id".to_string(),
                name: None,
                libraries: vec!["main".to_string()],
                default_library: None,
            })
            .expect_err("bad id");
        assert_eq!(bad_id.code, "invalid_request");
        assert_eq!(bad_id.details["reason"], json!("invalid_workspace_id"));

        let empty_name = hub
            .workspace_create(WorkspaceCreateParams {
                id: "ws".to_string(),
                name: Some("   ".to_string()),
                libraries: vec!["main".to_string()],
                default_library: None,
            })
            .expect_err("empty name");
        assert_eq!(empty_name.code, "invalid_request");

        let empty_libs = hub
            .workspace_create(WorkspaceCreateParams {
                id: "ws".to_string(),
                name: None,
                libraries: Vec::new(),
                default_library: None,
            })
            .expect_err("empty libraries");
        assert_eq!(empty_libs.details["reason"], json!("empty_libraries"));

        let duplicate = hub
            .workspace_create(WorkspaceCreateParams {
                id: "ws".to_string(),
                name: None,
                libraries: vec!["main".to_string(), "lib-alpha-main".to_string()],
                default_library: None,
            })
            .expect_err("duplicate");
        assert_eq!(duplicate.details["reason"], json!("duplicate_library"));

        let unknown = hub
            .workspace_create(WorkspaceCreateParams {
                id: "ws".to_string(),
                name: None,
                libraries: vec!["missing".to_string()],
                default_library: None,
            })
            .expect_err("unknown");
        assert_eq!(unknown.code, "unknown_library");

        let cross_tenant = hub
            .workspace_create(WorkspaceCreateParams {
                id: "ws".to_string(),
                name: None,
                libraries: vec!["beta-main".to_string()],
                default_library: None,
            })
            .expect_err("cross tenant");
        assert_eq!(cross_tenant.code, "out_of_scope");

        let bad_default = hub
            .workspace_create(WorkspaceCreateParams {
                id: "ws".to_string(),
                name: None,
                libraries: vec!["main".to_string()],
                default_library: Some("extra".to_string()),
            })
            .expect_err("default not member");
        assert_eq!(
            bad_default.details["reason"],
            json!("default_library_not_member")
        );

        // Failed validations must not persist anything or add audit entries.
        assert!(hub.workspace_list().expect("list").workspaces.is_empty());
        let state = hub.load_state().expect("state");
        assert!(state.workspaces.is_empty());
        assert!(state.audit.is_empty());

        hub.workspace_create(WorkspaceCreateParams {
            id: "ws".to_string(),
            name: None,
            libraries: vec!["main".to_string()],
            default_library: Some("main".to_string()),
        })
        .expect("create");

        let duplicate_id = hub
            .workspace_create(WorkspaceCreateParams {
                id: "ws".to_string(),
                name: None,
                libraries: vec!["extra".to_string()],
                default_library: None,
            })
            .expect_err("duplicate id");
        assert_eq!(duplicate_id.code, "conflict");
        assert_eq!(duplicate_id.details["reason"], json!("workspace_exists"));

        let dropped_default = hub
            .workspace_update(
                "ws",
                WorkspaceUpdateParams {
                    name: None,
                    libraries: Some(vec!["extra".to_string()]),
                    default_library: None,
                },
            )
            .expect_err("default dropped");
        assert_eq!(
            dropped_default.details["reason"],
            json!("default_library_not_member")
        );
    }

    #[test]
    fn workspaces_are_tenant_isolated_and_audited() {
        let (_tmp, alpha) = hub_with_libraries("alpha");
        let beta = Hub::with_tenant(alpha.hub_dir.clone(), "beta");
        alpha
            .workspace_create(WorkspaceCreateParams {
                id: "shared-name".to_string(),
                name: None,
                libraries: vec!["main".to_string()],
                default_library: None,
            })
            .expect("alpha create");
        beta.workspace_create(WorkspaceCreateParams {
            id: "shared-name".to_string(),
            name: None,
            libraries: vec!["beta-main".to_string()],
            default_library: None,
        })
        .expect("beta create same id");

        let alpha_list = alpha.workspace_list().expect("alpha list");
        assert_eq!(alpha_list.workspaces.len(), 1);
        assert_eq!(alpha_list.workspaces[0].tenant_id, "alpha");
        let beta_list = beta.workspace_list().expect("beta list");
        assert_eq!(beta_list.workspaces.len(), 1);
        assert_eq!(beta_list.workspaces[0].tenant_id, "beta");

        let gamma = Hub::with_tenant(alpha.hub_dir.clone(), "gamma");
        let missing = gamma.workspace_get("shared-name").expect_err("invisible");
        assert_eq!(missing.code, "not_found");

        let delete_other = beta.workspace_delete("missing").expect_err("missing");
        assert_eq!(delete_other.code, "not_found");
    }

    #[test]
    fn library_remove_is_blocked_while_referenced_by_workspace() {
        let (_tmp, hub) = hub_with_libraries("alpha");
        let created = hub
            .workspace_create(WorkspaceCreateParams {
                id: "ws-1".to_string(),
                name: None,
                libraries: vec!["main".to_string(), "extra".to_string()],
                default_library: None,
            })
            .expect("create");
        assert_eq!(created.workspace.libraries.len(), 2);
        let error = hub.library_remove("main").expect_err("referenced");
        assert_eq!(error.code, "conflict");
        assert_eq!(error.details["reason"], json!("workspace_reference"));
        assert_eq!(error.details["workspace_ids"], json!(["ws-1"]));
        assert_eq!(error.details["workspaces"], json!(["ws-1"]));
        // The library is still registered in the current tenant.
        assert_eq!(hub.library_list().expect("list").libraries.len(), 2);

        hub.workspace_delete("ws-1").expect("delete workspace");
        let removed = hub.library_remove("main").expect("remove after delete");
        assert!(removed.removed);
        assert_eq!(
            hub.workspace_status("ws-1")
                .expect_err("workspace gone")
                .code,
            "not_found"
        );
    }

    #[test]
    fn workspace_status_reports_offline_probes_and_snapshot_drift() {
        let (_tmp, hub) = hub_with_libraries("alpha");
        hub.workspace_create(WorkspaceCreateParams {
            id: "ws-1".to_string(),
            name: None,
            libraries: vec!["main".to_string(), "extra".to_string()],
            default_library: Some("extra".to_string()),
        })
        .expect("create");
        let status = hub.workspace_status("ws-1").expect("status");
        assert_eq!(status.workspace_id, "ws-1");
        assert_eq!(status.default_library, "extra");
        assert_eq!(status.libraries.len(), 2);
        assert!(!status.libraries[0].online);
        assert!(!status.libraries[0].default);
        assert!(status.libraries[1].default);
        assert!(status.libraries[0].error_code.is_some());

        // A drifted alias snapshot is reported as a mismatch instead of probing.
        let mut state = hub.load_state().expect("state");
        state.libraries[1].alias = "renamed".to_string();
        hub.save_state(&mut state).expect("save drifted");
        let drifted = hub.workspace_status("ws-1").expect("drifted status");
        assert!(!drifted.libraries[1].online);
        assert_eq!(drifted.libraries[1].matches_registration, Some(false));
        assert_eq!(
            drifted.libraries[1].error_code.as_deref(),
            Some("library_mismatch")
        );
    }
}
