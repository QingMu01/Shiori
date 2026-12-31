//! Clap command tree: global flags (`Cli`), the top-level `Commands` enum and,
//! in sibling files, the sub-command enums grouped by command family.
//!
//! Every sub-command enum is re-exported here so `cli` modules name them as
//! `args::CoreCommands` regardless of the file that defines them.

pub(crate) mod analysis;
pub(crate) mod content;
pub(crate) mod governance;
pub(crate) mod hub;
pub(crate) mod library;
pub(crate) mod workspace;

use std::path::PathBuf;

use clap::{Parser, Subcommand};

pub(crate) use self::analysis::{
    AnalysisCommands, AnalysisIndexCommands, AnalysisPolicyCommands, AnalysisProviderCommands,
    AnalysisProviderSetArgs, AnalysisSettingsCommands, AnalysisSwitchCommands,
};
pub(crate) use self::content::{ContentCommands, PreviewCommands};
pub(crate) use self::governance::{
    AccessRuleCommands, ApprovalCommands, ApprovalPolicyCommands, AuditCommands, BackupCommands,
    CollectionCommands, ConflictDecisionCommands, ControlledTermsCommands, EventsCommands,
    FieldPolicyCommands, MetadataCommands, RightsCommands, SearchServiceCommands,
    TagPromotionCommands,
};
pub(crate) use self::hub::{
    HubAssetCommands, HubCommands, HubContentCommands, HubLibraryCommands, HubPreviewCommands,
    HubTenantCommands, HubTransferCommands,
};
pub(crate) use self::library::{
    AssetCommands, CandidateCommands, CoreCommands, ExportCommands, ImportCommands,
    ImportRootCommands, JobCommands, MaintenanceCommands, MediaCommands, MediaIndexCommands,
    RetentionCommands, SessionCommands, UploadCommands,
};
pub(crate) use self::workspace::WorkspaceCommands;

#[derive(Parser)]
#[command(name = "shiori", version, about = "Shiori local asset library CLI")]
pub(crate) struct Cli {
    #[arg(long, global = true, value_name = "DIR")]
    pub(crate) runtime_dir: Option<PathBuf>,
    #[arg(long, global = true, value_name = "DIR")]
    pub(crate) hub_dir: Option<PathBuf>,
    /// Tenant id used by hub commands (default: default)
    #[arg(long, global = true, value_name = "ID", default_value = "default")]
    pub(crate) tenant: String,
    #[arg(long, global = true)]
    pub(crate) json: bool,
    #[command(subcommand)]
    pub(crate) command: Commands,
}

#[derive(Subcommand)]
pub(crate) enum Commands {
    /// Manage the Core daemon process
    Core {
        #[command(subcommand)]
        command: CoreCommands,
    },
    /// Manage data-channel sessions through the admin channel
    Session {
        #[command(subcommand)]
        command: SessionCommands,
    },
    /// Manage authorized import root directories
    ImportRoot {
        #[command(subcommand)]
        command: ImportRootCommands,
    },
    /// Plan and commit imports from an authorized root or upload session
    Import {
        #[command(subcommand)]
        command: ImportCommands,
    },
    /// Manage controlled upload sessions
    Upload {
        #[command(subcommand)]
        command: UploadCommands,
    },
    /// Inspect and modify asset content, placement and lifecycle
    Asset {
        #[command(subcommand)]
        command: AssetCommands,
    },
    /// Read or update trash retention and purge assets early
    Retention {
        #[command(subcommand)]
        command: RetentionCommands,
    },
    /// Inspect background jobs
    Job {
        #[command(subcommand)]
        command: JobCommands,
    },
    /// Generate and read previews
    Preview {
        #[command(subcommand)]
        command: PreviewCommands,
    },
    /// Inspect content formats, units and controlled previews
    Content {
        #[command(subcommand)]
        command: ContentCommands,
    },
    /// Query the current channel capabilities
    Capabilities,
    /// Create and manage session-scoped candidate sets
    Candidate {
        #[command(subcommand)]
        command: CandidateCommands,
    },
    /// Find assets or frames visually similar to a reference
    FindSimilar {
        /// Reference object as JSON, or a path to a JSON file
        #[arg(long, value_name = "JSON_OR_FILE")]
        reference: String,
        /// Granularity: asset or frame
        #[arg(long, default_value = "asset", value_name = "asset|frame")]
        granularity: String,
        /// Maximum number of results (1-50)
        #[arg(long)]
        limit: Option<u32>,
        /// Filters as a JSON object, or a path to a JSON file
        #[arg(long, value_name = "JSON_OR_FILE")]
        filters: Option<String>,
        /// Request a numbered preview of the given kind
        #[arg(long, value_name = "frame|contact_sheet|filmstrip|slot_overlay")]
        preview_kind: Option<String>,
        /// Preview background: checkerboard, light or dark
        #[arg(long, value_name = "checkerboard|light|dark")]
        preview_background: Option<String>,
        /// Preview contact-sheet columns
        #[arg(long)]
        preview_columns: Option<u32>,
        /// Inline preview image bytes (JSON output only)
        #[arg(long)]
        preview_inline: bool,
        /// Include the reference asset itself in results
        #[arg(long)]
        include_same_asset: bool,
        /// Include assets whose primary Blob is identical to the reference
        #[arg(long)]
        include_identical_sources: bool,
        /// Opaque pagination cursor
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Search active assets by query and structured filters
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
        /// Maximum number of results (1-50)
        #[arg(long)]
        limit: Option<u32>,
        /// Result granularity: asset or frame
        #[arg(long, default_value = "asset", value_name = "asset|frame")]
        result_level: String,
        /// Opaque pagination cursor
        #[arg(long)]
        cursor: Option<String>,
        /// Require membership in this collection ID (repeatable, comma-separated)
        #[arg(long = "collection", value_delimiter = ',')]
        collections: Vec<String>,
        /// Exact authoritative series name
        #[arg(long)]
        series: Option<String>,
        /// Exact authoritative category name
        #[arg(long)]
        category: Option<String>,
        /// Require these metadata fields to be missing (repeatable, comma-separated)
        #[arg(long = "missing-field", value_delimiter = ',')]
        missing_fields: Vec<String>,
    },
    /// Manage model analysis providers, settings, policies, batches and coverage
    Analysis {
        #[command(subcommand)]
        command: AnalysisCommands,
    },
    /// Pause or resume derived processing and index consumption
    Maintenance {
        #[command(subcommand)]
        command: MaintenanceCommands,
    },
    /// Manage timed-media derived indexing
    Media {
        #[command(subcommand)]
        command: MediaCommands,
    },
    /// Update, revert or review asset metadata
    Metadata {
        #[command(subcommand)]
        command: MetadataCommands,
    },
    /// Manage virtual collections and their members
    Collection {
        #[command(subcommand)]
        command: CollectionCommands,
    },
    /// Read or update library-wide metadata field policies
    FieldPolicy {
        #[command(subcommand)]
        command: FieldPolicyCommands,
    },
    /// Read or configure automatic tag promotion and roll back batches
    TagPromotion {
        #[command(subcommand)]
        command: TagPromotionCommands,
    },
    /// List or set controlled vocabulary terms and aliases
    ControlledTerms {
        #[command(subcommand)]
        command: ControlledTermsCommands,
    },
    /// Read the audit log
    Audit {
        #[command(subcommand)]
        command: AuditCommands,
    },
    /// Watch library events using long polling
    Events {
        #[command(subcommand)]
        command: EventsCommands,
    },
    /// Inspect recorded conflict decisions (admin channel)
    ConflictDecisions {
        #[command(subcommand)]
        command: ConflictDecisionCommands,
    },
    /// Submit and inspect controlled exports and deliveries
    Export {
        #[command(subcommand)]
        command: ExportCommands,
    },
    /// Request, review, execute or revoke human approvals
    Approval {
        #[command(subcommand)]
        command: ApprovalCommands,
    },
    /// Create, verify and restore library backups
    Backup {
        #[command(subcommand)]
        command: BackupCommands,
    },
    /// Read authoritative rights facts and perform admin rights maintenance
    Rights {
        #[command(subcommand)]
        command: RightsCommands,
    },
    /// Manage independent read access rules (admin channel)
    AccessRule {
        #[command(subcommand)]
        command: AccessRuleCommands,
    },
    /// Configure and synchronize the optional independent read-only search service
    SearchService {
        #[command(subcommand)]
        command: SearchServiceCommands,
    },
    /// Coordinate multiple libraries: registration, cross-library search and transfers
    Hub {
        #[command(subcommand)]
        command: HubCommands,
    },
    /// Manage tenant-scoped workspaces of registered libraries
    Workspace {
        #[command(subcommand)]
        command: WorkspaceCommands,
    },
}
