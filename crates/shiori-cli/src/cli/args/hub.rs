//! Sub-commands for `shiori hub` (libraries, search, routed reads, transfer and tenants).

use std::path::PathBuf;

use clap::Subcommand;

#[derive(Subcommand)]
pub(crate) enum HubCommands {
    /// Register, list, remove or probe libraries known to the hub
    Library {
        #[command(subcommand)]
        command: HubLibraryCommands,
    },
    /// Search across multiple libraries with RRF merge and deduplication
    Search {
        /// Natural-language or keyword query
        #[arg(value_name = "QUERY")]
        query: Option<String>,
        /// Filters as a JSON object, or a path to a JSON file
        #[arg(long, value_name = "JSON_OR_FILE", conflicts_with = "filters_file")]
        filters: Option<String>,
        /// Path to a JSON filters file
        #[arg(long, value_name = "FILE")]
        filters_file: Option<PathBuf>,
        /// Library aliases or IDs to search (repeatable, comma-separated; default all)
        #[arg(long = "library", value_delimiter = ',')]
        libraries: Vec<String>,
        /// Maximum number of merged results (1-50)
        #[arg(long)]
        limit: Option<u32>,
        /// Opaque hub pagination cursor
        #[arg(long)]
        cursor: Option<String>,
        /// Result granularity: asset or frame
        #[arg(long, default_value = "asset", value_name = "asset|frame")]
        result_level: String,
        /// Request a preview reference per result: contact_sheet or filmstrip
        #[arg(long, value_name = "contact_sheet|filmstrip")]
        preview_kind: Option<String>,
        /// Preview background: checkerboard, light or dark
        #[arg(long, value_name = "checkerboard|light|dark")]
        preview_background: Option<String>,
        /// Contact-sheet preview columns
        #[arg(long)]
        preview_columns: Option<u32>,
        /// Ask each Core to inline preview PNG bytes
        #[arg(long)]
        preview_inline: bool,
        /// Principal kind override: ai or human
        #[arg(long, value_name = "ai|human")]
        principal_kind: Option<String>,
        /// Principal id override
        #[arg(long)]
        principal_id: Option<String>,
    },
    /// Read assets or content through a specific library
    Asset {
        #[command(subcommand)]
        command: HubAssetCommands,
    },
    /// Read previews through a specific library
    Preview {
        #[command(subcommand)]
        command: HubPreviewCommands,
    },
    /// Read content through a specific library
    Content {
        #[command(subcommand)]
        command: HubContentCommands,
    },
    /// Plan, commit, resume and inspect cross-library transfers
    Transfer {
        #[command(subcommand)]
        command: HubTransferCommands,
    },
    /// Inspect tenant configuration and quotas
    Tenant {
        #[command(subcommand)]
        command: HubTenantCommands,
    },
}

#[derive(Subcommand)]
pub(crate) enum HubTenantCommands {
    /// List the current tenant (or all configured tenants with --all)
    List {
        /// Include every tenant configured in this hub (management metadata)
        #[arg(long)]
        all: bool,
    },
    /// Show the current tenant's library count and quota
    Get,
    /// Set the current tenant's quota (replaces existing quota)
    SetQuota {
        /// Maximum number of libraries registered for the tenant (> 0)
        #[arg(long)]
        max_libraries: Option<u32>,
        /// Maximum transfer package size in bytes (0 blocks non-empty transfers)
        #[arg(long)]
        max_transfer_bytes: Option<u64>,
        /// Clear all quota limits for the tenant
        #[arg(long)]
        clear: bool,
    },
}

#[derive(Subcommand)]
pub(crate) enum HubLibraryCommands {
    /// Register a running library with the hub
    Add {
        #[arg(long)]
        alias: String,
        #[arg(long, value_name = "DIR")]
        library: PathBuf,
        #[arg(long, value_name = "DIR")]
        runtime_dir: PathBuf,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        weight: Option<f64>,
        /// Data-channel TCP address (IP:PORT) overriding runtime data.tcp
        #[arg(long, value_name = "ADDR")]
        data_address: Option<String>,
        /// Admin-channel TCP address (IP:PORT) overriding runtime admin.tcp
        #[arg(long, value_name = "ADDR")]
        admin_address: Option<String>,
        /// Environment variable holding the admin token
        #[arg(long, value_name = "ENV")]
        admin_token_env: Option<String>,
        /// File holding the admin token
        #[arg(long, value_name = "FILE")]
        admin_token_file: Option<PathBuf>,
    },
    /// List registered libraries
    List,
    /// Remove a registered library alias
    Remove {
        #[arg(long)]
        alias: String,
    },
    /// Probe online status, library identity and schema version
    Probe {
        #[arg(long)]
        alias: Option<String>,
    },
    /// Hand a library over to a replacement Core (restored copy / new host)
    Failover {
        #[arg(long)]
        alias: String,
        #[arg(long, value_name = "DIR")]
        library: PathBuf,
        #[arg(long, value_name = "DIR")]
        runtime_dir: PathBuf,
        #[arg(long, value_name = "ADDR")]
        data_address: Option<String>,
        #[arg(long, value_name = "ADDR")]
        admin_address: Option<String>,
        #[arg(long, value_name = "ENV")]
        admin_token_env: Option<String>,
        #[arg(long, value_name = "FILE")]
        admin_token_file: Option<PathBuf>,
        #[arg(long)]
        timeout_seconds: Option<u64>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        weight: Option<f64>,
    },
}

#[derive(Subcommand)]
pub(crate) enum HubAssetCommands {
    /// Fetch one asset from a specific library
    Get {
        #[arg(long)]
        library: String,
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        version_id: Option<String>,
        #[arg(long)]
        include_suggestions: bool,
    },
}

#[derive(Subcommand)]
pub(crate) enum HubPreviewCommands {
    /// Generate a preview manifest through a specific library
    Get {
        #[arg(long)]
        library: String,
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        version_id: Option<String>,
        #[arg(long, value_name = "frame|contact_sheet|filmstrip|slot_overlay")]
        kind: String,
        #[arg(long)]
        sequence: Option<String>,
        #[arg(long)]
        frame_key: Option<String>,
        /// Frame selection when --frame-key is omitted (representative)
        #[arg(long, value_name = "representative")]
        frame_selector: Option<String>,
        #[arg(long, value_name = "checkerboard|light|dark")]
        background: Option<String>,
        #[arg(long)]
        columns: Option<u32>,
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Read a preview and optionally write its PNG locally
    Read {
        #[arg(long)]
        library: String,
        #[arg(long)]
        preview_id: String,
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
pub(crate) enum HubContentCommands {
    /// Read raw content bytes (base64 JSON or --output file)
    Read {
        #[arg(long)]
        library: String,
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        version_id: Option<String>,
        #[arg(long, value_name = "ROLE")]
        file_role: Option<String>,
        #[arg(long)]
        ordinal: Option<u32>,
        #[arg(long)]
        offset: Option<u64>,
        #[arg(long)]
        max_bytes: Option<u64>,
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Inspect one asset's content format profile through a specific library
    Inspect {
        #[arg(long)]
        library: String,
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        version_id: Option<String>,
        #[arg(long)]
        include_units: bool,
        #[arg(long)]
        units_limit: Option<u32>,
        #[arg(long)]
        units_cursor: Option<String>,
    },
}

#[derive(Subcommand)]
pub(crate) enum HubTransferCommands {
    /// Plan a transfer without changing either library
    Plan {
        #[arg(long)]
        source: String,
        #[arg(long)]
        target: String,
        #[arg(long)]
        asset_id: String,
        #[arg(long, value_name = "PATH")]
        placement: Option<String>,
    },
    /// Execute transfer steps (export, import, finalize)
    Commit {
        #[arg(long, conflicts_with = "plan")]
        transfer_id: Option<String>,
        /// Existing plan id or plan JSON file returned by `transfer plan`
        #[arg(long, conflicts_with = "transfer_id")]
        plan: Option<String>,
        #[arg(long)]
        source: Option<String>,
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        asset_id: Option<String>,
        #[arg(long, value_name = "PATH")]
        placement: Option<String>,
        /// Stop after this step: export, import or finalize
        #[arg(long, value_name = "export|import|finalize")]
        stop_after: Option<String>,
    },
    /// Show persisted progress plus live receipts and verification
    Status {
        #[arg(long)]
        transfer_id: String,
    },
    /// Continue an interrupted transfer (single id or --all)
    Resume {
        #[arg(long)]
        transfer_id: Option<String>,
        #[arg(long)]
        all: bool,
    },
    /// List persisted transfers
    List,
}
