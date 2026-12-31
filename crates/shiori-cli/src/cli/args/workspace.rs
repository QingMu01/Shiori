//! Sub-commands for `shiori workspace` (tenant-scoped workspace control).

use clap::Subcommand;

#[derive(Subcommand)]
pub(crate) enum WorkspaceCommands {
    /// List workspaces in the current tenant
    List,
    /// Show one workspace
    Get {
        /// Workspace identifier
        #[arg(
            value_name = "ID",
            required_unless_present = "workspace_flag",
            conflicts_with = "workspace_flag"
        )]
        workspace_id: Option<String>,
        /// Workspace identifier (flag form)
        #[arg(
            long = "workspace",
            alias = "id",
            value_name = "ID",
            conflicts_with = "workspace_id"
        )]
        workspace_flag: Option<String>,
    },
    /// Create a workspace from registered libraries
    Create {
        /// Workspace identifier (1-64 chars of A-Za-z0-9._-)
        #[arg(
            value_name = "ID",
            required_unless_present = "id_flag",
            conflicts_with = "id_flag"
        )]
        workspace_id: Option<String>,
        /// Workspace identifier (flag form)
        #[arg(long = "id", value_name = "ID", conflicts_with = "workspace_id")]
        id_flag: Option<String>,
        /// Display name (defaults to the id, 1-120 chars after trimming)
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
        /// Registered library aliases or IDs (comma-separated, repeatable)
        #[arg(
            long = "libraries",
            value_delimiter = ',',
            value_name = "ALIAS,ALIAS",
            required = true
        )]
        libraries: Vec<String>,
        /// Default library alias or ID (must be one of --libraries)
        #[arg(long = "default", value_name = "ALIAS")]
        default_library: Option<String>,
    },
    /// Update a workspace name, libraries or default library
    Update {
        /// Workspace identifier
        #[arg(
            value_name = "ID",
            required_unless_present = "workspace_flag",
            conflicts_with = "workspace_flag"
        )]
        workspace_id: Option<String>,
        /// Workspace identifier (flag form)
        #[arg(
            long = "workspace",
            alias = "id",
            value_name = "ID",
            conflicts_with = "workspace_id"
        )]
        workspace_flag: Option<String>,
        /// New display name
        #[arg(long, value_name = "NAME")]
        name: Option<String>,
        /// Replace the library set (comma-separated, repeatable)
        #[arg(long = "libraries", value_delimiter = ',', value_name = "ALIAS,ALIAS")]
        libraries: Vec<String>,
        /// New default library alias or ID (must belong to the workspace)
        #[arg(long = "default", value_name = "ALIAS")]
        default_library: Option<String>,
    },
    /// Delete a workspace
    Delete {
        /// Workspace identifier
        #[arg(
            value_name = "ID",
            required_unless_present = "workspace_flag",
            conflicts_with = "workspace_flag"
        )]
        workspace_id: Option<String>,
        /// Workspace identifier (flag form)
        #[arg(
            long = "workspace",
            alias = "id",
            value_name = "ID",
            conflicts_with = "workspace_id"
        )]
        workspace_flag: Option<String>,
    },
    /// Probe online status and identity of every workspace library
    Status {
        /// Workspace identifier
        #[arg(
            value_name = "ID",
            required_unless_present = "workspace_flag",
            conflicts_with = "workspace_flag"
        )]
        workspace_id: Option<String>,
        /// Workspace identifier (flag form)
        #[arg(
            long = "workspace",
            alias = "id",
            value_name = "ID",
            conflicts_with = "workspace_id"
        )]
        workspace_flag: Option<String>,
    },
}
