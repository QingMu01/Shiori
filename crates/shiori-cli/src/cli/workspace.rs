//! `shiori workspace list|get|create|update|delete|status` — tenant-scoped
//! workspace control commands backed by `shiori-hub`.

use std::path::Path;

use shiori_hub::{
    Hub, WorkspaceCreateParams, WorkspaceGetResult, WorkspaceListResult, WorkspaceRecord,
    WorkspaceStatusResult, WorkspaceUpdateParams,
};

use super::CliError;
use super::args::WorkspaceCommands;
use super::hub::{hub_error_message, hub_print_json};

fn require_workspace_id(
    positional: Option<String>,
    flag: Option<String>,
) -> Result<String, CliError> {
    positional
        .or(flag)
        .ok_or_else(|| CliError::with_code("workspace ID is required", 2))
}

fn workspace_error(error: shiori_hub::HubError) -> CliError {
    // Argument/validation failures exit 2 like clap usage errors; hub
    // operation failures (conflict, not_found, offline, ...) exit 1.
    let validation = matches!(
        error.code.as_str(),
        "invalid_request" | "unknown_library" | "out_of_scope"
    );
    CliError::with_code(hub_error_message(&error), if validation { 2 } else { 1 })
}

fn print_workspace_human(workspace: &WorkspaceRecord) {
    let libraries: Vec<String> = workspace
        .libraries
        .iter()
        .map(|member| format!("{}:{}", member.library_alias, member.library_id))
        .collect();
    println!(
        "Workspace {} name={} tenant={} default={} libraries={}",
        workspace.id,
        workspace.name,
        workspace.tenant_id,
        workspace.default_library,
        libraries.join(",")
    );
}

fn print_list_human(result: &WorkspaceListResult) {
    if result.workspaces.is_empty() {
        println!("No workspaces found");
        return;
    }
    for workspace in &result.workspaces {
        print_workspace_human(workspace);
    }
}

fn print_get_human(result: &WorkspaceGetResult) {
    print_workspace_human(&result.workspace);
}

fn print_status_human(result: &WorkspaceStatusResult) {
    println!(
        "Workspace {} name={} tenant={} default={}",
        result.workspace_id, result.name, result.tenant_id, result.default_library
    );
    for library in &result.libraries {
        if library.online {
            println!(
                "  {} ({}) default={} online schema={} served={} matches_registration={}",
                library.alias,
                library.library_id,
                library.default,
                library
                    .schema_version
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "unknown".to_string()),
                library.served_library_id.as_deref().unwrap_or("unknown"),
                library
                    .matches_registration
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "unknown".to_string())
            );
        } else {
            println!(
                "  {} ({}) default={} offline error={}",
                library.alias,
                library.library_id,
                library.default,
                library.error_code.as_deref().unwrap_or("unavailable")
            );
            if let Some(error) = &library.error {
                println!("    {error}");
            }
        }
    }
}

pub(crate) fn cmd_workspace(
    hub_dir: &Path,
    json_output: bool,
    tenant: &str,
    command: WorkspaceCommands,
) -> Result<(), CliError> {
    shiori_hub::tenant::validate_tenant_id(tenant)
        .map_err(|error| CliError::with_code(hub_error_message(&error), 2))?;
    let hub = Hub::with_tenant(hub_dir, tenant);
    match command {
        WorkspaceCommands::List => {
            let result = hub.workspace_list().map_err(workspace_error)?;
            if json_output {
                hub_print_json(&result)?;
            } else {
                print_list_human(&result);
            }
        }
        WorkspaceCommands::Get {
            workspace_id,
            workspace_flag,
        } => {
            let workspace_id = require_workspace_id(workspace_id, workspace_flag)?;
            let result = hub.workspace_get(&workspace_id).map_err(workspace_error)?;
            if json_output {
                hub_print_json(&result)?;
            } else {
                print_get_human(&result);
            }
        }
        WorkspaceCommands::Create {
            workspace_id,
            id_flag,
            name,
            libraries,
            default_library,
        } => {
            let id = require_workspace_id(workspace_id, id_flag)?;
            let result = hub
                .workspace_create(WorkspaceCreateParams {
                    id,
                    name,
                    libraries,
                    default_library,
                })
                .map_err(workspace_error)?;
            if json_output {
                hub_print_json(&result)?;
            } else {
                print_get_human(&result);
            }
        }
        WorkspaceCommands::Update {
            workspace_id,
            workspace_flag,
            name,
            libraries,
            default_library,
        } => {
            let workspace_id = require_workspace_id(workspace_id, workspace_flag)?;
            let result = hub
                .workspace_update(
                    &workspace_id,
                    WorkspaceUpdateParams {
                        name,
                        libraries: (!libraries.is_empty()).then_some(libraries),
                        default_library,
                    },
                )
                .map_err(workspace_error)?;
            if json_output {
                hub_print_json(&result)?;
            } else {
                print_get_human(&result);
            }
        }
        WorkspaceCommands::Delete {
            workspace_id,
            workspace_flag,
        } => {
            let workspace_id = require_workspace_id(workspace_id, workspace_flag)?;
            let result = hub
                .workspace_delete(&workspace_id)
                .map_err(workspace_error)?;
            if json_output {
                hub_print_json(&result)?;
            } else {
                println!("Deleted workspace {}", result.workspace_id);
            }
        }
        WorkspaceCommands::Status {
            workspace_id,
            workspace_flag,
        } => {
            let workspace_id = require_workspace_id(workspace_id, workspace_flag)?;
            let result = hub
                .workspace_status(&workspace_id)
                .map_err(workspace_error)?;
            if json_output {
                hub_print_json(&result)?;
            } else {
                print_status_human(&result);
            }
        }
    }
    Ok(())
}
