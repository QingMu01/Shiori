use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use shiori_api::{
    AddImportRootParams, AnalysisBatchByClassParams, AnalysisBatchParams,
    AnalysisBatchPreviewResult, AnalysisBatchSubmitResult, AnalysisCoverageParams,
    AnalysisCoverageResult, AnalysisPolicy, AnalysisPolicyListResult, AnalysisProviderKind,
    AnalysisTrigger, AnalysisUsageParams, AnalysisUsageResult, AnalysisWindow, ApiClient,
    AssetClass, AuditOutcome, AuditReadParams, AuditReadResult, CapabilityTier, ClientError,
    CollectionOperation, CollectionOperationKind, CollectionsListParams, CollectionsListResult,
    CollectionsUpdateParams, CollectionsUpdateResult, ControlledTermSetParams, FieldPolicyMode,
    FieldPolicySetParams, GetAnalysisPolicyParams, GetFieldPolicyParams, GetJobParams,
    ImportCommitParams, ImportCommitResult, ImportPlanResult, IssueSessionParams, JobKind,
    JobStatus, JobView, JobsListParams, JobsListResult, MetadataUpdateMode, PreviewBackground,
    PreviewKind, PreviewManifest, PreviewReadParams, PreviewReadResult, PreviewsGetParams,
    PrincipalKind, PrincipalRef, RefreshSessionParams, RemoveAnalysisProviderParams,
    RemoveImportRootParams, RevertMetadataItem, RevertMetadataParams, ReviewItemStatus,
    ReviewMetadataItem, ReviewMetadataParams, RevokeSessionParams, SessionListParams,
    SessionStatus, SetAnalysisProviderParams, SetAnalysisSettingsParams, SetTierParams,
    TagPromotionListParams, TagPromotionListResult, TagPromotionPolicy, TagPromotionRevertParams,
    TagPromotionRevertResult, TagPromotionSetParams, TaskKind, UpdateMetadataItem,
    UpdateMetadataParams, UpdateMetadataResult,
};

#[derive(Parser)]
#[command(name = "shiori", version, about = "Shiori local asset library CLI")]
struct Cli {
    #[arg(long, global = true, value_name = "DIR")]
    runtime_dir: Option<PathBuf>,
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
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
    /// Plan and commit imports from an authorized root
    Import {
        #[command(subcommand)]
        command: ImportCommands,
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
}

#[derive(Subcommand)]
enum MetadataCommands {
    /// Patch descriptive metadata with revision preconditions
    Update {
        /// Items as a JSON array, or a path to a JSON file
        #[arg(long, value_name = "JSON_OR_FILE")]
        items: Option<String>,
        /// Single-item asset ID
        #[arg(long)]
        asset_id: Option<String>,
        /// Single-item expected metadata revision
        #[arg(long)]
        expected_metadata_revision: Option<u64>,
        /// Single-item expected current version ID
        #[arg(long)]
        expected_version: Option<String>,
        /// Single-item patch mode: merge or fill_missing
        #[arg(long, default_value = "merge", value_name = "merge|fill_missing")]
        mode: String,
        /// Single-item patch as a JSON object
        #[arg(long, value_name = "JSON")]
        patch: Option<String>,
        /// Validate without writing
        #[arg(long)]
        dry_run: bool,
        /// Abort the whole batch if any item fails
        #[arg(long)]
        atomic: bool,
        /// Idempotency key for the request
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Restore metadata fields to their value at an earlier revision
    Revert {
        /// Items as a JSON array, or a path to a JSON file
        #[arg(long, value_name = "JSON_OR_FILE")]
        items: Option<String>,
        /// Single-item asset ID
        #[arg(long)]
        asset_id: Option<String>,
        /// Single-item expected metadata revision
        #[arg(long)]
        expected_metadata_revision: Option<u64>,
        /// Single-item target revision
        #[arg(long)]
        to_revision: Option<u64>,
        /// Field to restore for the single-item form (repeatable, comma-separated)
        #[arg(long = "field", value_delimiter = ',')]
        fields: Vec<String>,
        /// Validate without writing
        #[arg(long)]
        dry_run: bool,
        /// Abort the whole batch if any item fails
        #[arg(long)]
        atomic: bool,
        /// Idempotency key for the request
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Mark unreviewed metadata fields as accepted (human session only on data channel)
    Review {
        /// Items as a JSON array, or a path to a JSON file
        #[arg(long, value_name = "JSON_OR_FILE")]
        items: Option<String>,
        /// Single-item asset ID
        #[arg(long)]
        asset_id: Option<String>,
        /// Single-item expected metadata revision
        #[arg(long)]
        expected_metadata_revision: Option<u64>,
        /// Field to review for the single-item form (repeatable, comma-separated)
        #[arg(long = "field", value_delimiter = ',')]
        fields: Vec<String>,
        /// Validate without writing
        #[arg(long)]
        dry_run: bool,
        /// Abort the whole batch if any item fails
        #[arg(long)]
        atomic: bool,
        /// Idempotency key for the request
        #[arg(long)]
        idempotency_key: Option<String>,
    },
}

#[derive(Subcommand)]
enum CollectionCommands {
    /// List collections
    List {
        /// Restrict to these collection IDs (repeatable, comma-separated)
        #[arg(long = "collection-id", value_delimiter = ',')]
        collection_ids: Vec<String>,
    },
    /// Create a collection
    Create {
        #[arg(long)]
        name: String,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Rename or change a collection's description
    Rename {
        #[arg(long)]
        collection_id: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        expected_revision: Option<u64>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Delete a collection and its memberships
    Delete {
        #[arg(long)]
        collection_id: String,
        #[arg(long)]
        expected_revision: Option<u64>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Add assets to a collection
    Add {
        #[arg(long)]
        collection_id: String,
        #[arg(long = "asset-id", alias = "asset-ids", value_delimiter = ',')]
        asset_ids: Vec<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Remove assets from a collection
    Remove {
        #[arg(long)]
        collection_id: String,
        #[arg(long = "asset-id", alias = "asset-ids", value_delimiter = ',')]
        asset_ids: Vec<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
}

#[derive(Subcommand)]
enum FieldPolicyCommands {
    /// Show one field policy
    Get {
        #[arg(long)]
        field: String,
    },
    /// List all field policies
    List,
    /// Set a field policy
    Set {
        #[arg(long)]
        field: String,
        #[arg(long, value_name = "open|restricted")]
        mode: String,
        /// Comma-separated allowed kinds (ai, human)
        #[arg(long, value_delimiter = ',')]
        allowed_kinds: Vec<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
}

#[derive(Subcommand)]
enum TagPromotionCommands {
    /// Show the tag promotion policy
    Get,
    /// Update the tag promotion policy
    Set {
        #[arg(long, num_args = 0..=1, default_missing_value = "true", action = clap::ArgAction::Set, value_name = "true|false")]
        enabled: Option<bool>,
        #[arg(long)]
        min_confidence: Option<f64>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// List promotion records
    List {
        #[arg(long)]
        batch_key: Option<String>,
        #[arg(long)]
        asset_id: Option<String>,
    },
    /// Roll back all promotions in a batch
    Revert {
        #[arg(long)]
        batch_key: String,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
}

#[derive(Subcommand)]
enum ControlledTermsCommands {
    /// List controlled terms and aliases
    List,
    /// Add or replace a controlled term's aliases
    Set {
        #[arg(long)]
        canonical: String,
        /// Alias (repeatable, comma-separated)
        #[arg(long = "alias", alias = "aliases", value_delimiter = ',')]
        aliases: Vec<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
}

#[derive(Subcommand)]
enum AuditCommands {
    /// Read audit events in seq order
    Read {
        #[arg(long)]
        after_seq: Option<u64>,
        #[arg(long)]
        limit: Option<u32>,
        #[arg(long)]
        asset_id: Option<String>,
        #[arg(long)]
        session_id: Option<String>,
        #[arg(long)]
        command: Option<String>,
        #[arg(long, value_name = "ok|error")]
        result: Option<String>,
    },
}

#[derive(Subcommand)]
enum CoreCommands {
    /// Start a Core daemon for a library
    Start {
        #[arg(long, value_name = "DIR")]
        library: PathBuf,
        /// Run in the foreground instead of detaching
        #[arg(long)]
        foreground: bool,
    },
    /// Show Core server status
    Status,
    /// Ask the running Core daemon to shut down
    Stop,
}

#[derive(Subcommand)]
enum SessionCommands {
    /// Issue a new session token (shown once)
    Issue {
        #[arg(long)]
        subject: String,
        #[arg(long)]
        adapter: String,
        #[arg(long)]
        client: Option<String>,
        #[arg(long, default_value = "read_only")]
        tier: String,
        #[arg(long)]
        ttl_seconds: Option<u64>,
        #[arg(long)]
        label: Option<String>,
        #[arg(long, default_value = "ai")]
        principal_kind: String,
    },
    /// List sessions
    List {
        #[arg(long)]
        exclude_revoked: bool,
    },
    /// Refresh a session expiry
    Refresh {
        #[arg(long)]
        session_id: String,
        #[arg(long)]
        ttl_seconds: Option<u64>,
    },
    /// Change a session's capability tier
    SetTier {
        #[arg(long)]
        session_id: String,
        #[arg(long)]
        tier: String,
    },
    /// Revoke a session
    Revoke {
        #[arg(long)]
        session_id: String,
    },
}

#[derive(Subcommand)]
enum ImportRootCommands {
    /// Authorize an import root directory
    Add {
        #[arg(value_name = "PATH")]
        path: String,
        #[arg(long)]
        label: Option<String>,
    },
    /// List authorized import roots
    List,
    /// Remove an authorized import root
    Remove {
        #[arg(value_name = "ROOT_ID")]
        root_id: String,
    },
}

#[derive(Subcommand)]
enum ImportCommands {
    /// Validate a manifest, render draft previews and create an import draft
    Plan {
        #[arg(long)]
        root_id: String,
        #[arg(long, value_name = "FILE")]
        manifest: PathBuf,
    },
    /// Commit a planned import draft as an asynchronous job
    Commit {
        #[arg(long)]
        draft_id: String,
        /// Wait for the import job to reach a terminal state
        #[arg(long)]
        wait: bool,
    },
}

#[derive(Subcommand)]
enum JobCommands {
    /// Show a background job's status, progress and result
    Get {
        #[arg(long)]
        job_id: String,
    },
    /// List visible background jobs
    List {
        #[arg(long, value_name = "queued|running|succeeded|partial|failed|cancelled")]
        status: Option<String>,
        #[arg(long, value_name = "import_commit|analysis_batch")]
        kind: Option<String>,
        #[arg(long)]
        limit: Option<u32>,
        #[arg(long)]
        cursor: Option<String>,
    },
}

#[derive(Subcommand)]
enum AnalysisCommands {
    /// Configure analysis model providers
    Provider {
        #[command(subcommand)]
        command: AnalysisProviderCommands,
    },
    /// Read or update library-wide analysis settings
    Settings {
        #[command(subcommand)]
        command: AnalysisSettingsCommands,
    },
    /// Read or update per-task analysis policies
    Policy {
        #[command(subcommand)]
        command: AnalysisPolicyCommands,
    },
    /// Preview an analysis batch without writing or calling providers
    Preview {
        #[arg(
            long,
            value_name = "semantic_analysis|text_embedding|visual_embedding|ocr"
        )]
        task_kind: String,
        #[arg(long = "asset-id", value_delimiter = ',')]
        asset_ids: Vec<String>,
        #[arg(long, value_parser = parse_batch_class, conflicts_with = "asset_ids", value_name = "static_image|frame_sequence")]
        asset_class: Option<AssetClass>,
        #[arg(long = "collection-id", alias = "collection", conflicts_with_all = ["asset_ids", "asset_class"])]
        collection_id: Option<String>,
        #[arg(long)]
        retry_failed: bool,
    },
    /// Submit an analysis batch job
    Submit {
        #[arg(
            long,
            value_name = "semantic_analysis|text_embedding|visual_embedding|ocr"
        )]
        task_kind: String,
        #[arg(long = "asset-id", value_delimiter = ',')]
        asset_ids: Vec<String>,
        #[arg(long, value_parser = parse_batch_class, conflicts_with = "asset_ids", value_name = "static_image|frame_sequence")]
        asset_class: Option<AssetClass>,
        #[arg(long = "collection-id", alias = "collection", conflicts_with_all = ["asset_ids", "asset_class"])]
        collection_id: Option<String>,
        #[arg(long)]
        retry_failed: bool,
        #[arg(long)]
        wait: bool,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Show analysis coverage for active assets
    Coverage {
        #[arg(long = "asset-id", value_delimiter = ',')]
        asset_ids: Vec<String>,
        #[arg(
            long = "collection",
            alias = "collection-id",
            conflicts_with = "asset_ids"
        )]
        collection_id: Option<String>,
    },
    /// Show analysis usage ledger and daily budget
    Usage {
        #[arg(long, value_name = "YYYY-MM-DD")]
        day: Option<String>,
    },
}

#[derive(Subcommand)]
enum AnalysisProviderCommands {
    /// Add or update a provider (API key comes from an environment variable name)
    Set {
        #[arg(long)]
        provider_id: String,
        #[arg(long, default_value = "http_json")]
        kind: String,
        #[arg(long)]
        endpoint: String,
        #[arg(long)]
        model: String,
        #[arg(long)]
        version: String,
        /// Comma-separated tasks. Add multimodal_rerank to visual_embedding to score search frames.
        #[arg(long, value_delimiter = ',')]
        capabilities: Vec<String>,
        #[arg(long)]
        cost_cents_per_call: u64,
        #[arg(long)]
        api_key_env: Option<String>,
        #[arg(long, num_args = 0..=1, default_missing_value = "true", action = clap::ArgAction::Set, value_name = "true|false")]
        enabled: Option<bool>,
    },
    /// List configured providers (never returns secret values)
    List,
    /// Remove a provider while keeping existing derived results
    Remove {
        #[arg(long)]
        provider_id: String,
    },
}

#[derive(Subcommand)]
enum AnalysisSettingsCommands {
    /// Show analysis settings
    Get,
    /// Update analysis settings
    Set {
        #[arg(long)]
        timezone: Option<String>,
        #[arg(long)]
        daily_budget_cents: Option<u64>,
        #[arg(long)]
        max_concurrency: Option<u32>,
    },
}

#[derive(Subcommand)]
enum AnalysisPolicyCommands {
    /// Show one task policy
    Get {
        #[arg(
            long,
            value_name = "semantic_analysis|text_embedding|visual_embedding|ocr"
        )]
        task_kind: String,
    },
    /// List all task policies
    List,
    /// Update one task policy
    Set {
        #[arg(
            long,
            value_name = "semantic_analysis|text_embedding|visual_embedding|ocr"
        )]
        task_kind: String,
        #[arg(long, num_args = 0..=1, default_missing_value = "true", action = clap::ArgAction::Set, value_name = "true|false")]
        enabled: Option<bool>,
        #[arg(long, value_name = "auto|manual|scheduled")]
        trigger: String,
        #[arg(long = "window", alias = "windows", value_name = "HH:MM-HH:MM")]
        windows: Vec<String>,
        #[arg(long)]
        provider_id: Option<String>,
        #[arg(long, num_args = 0..=1, default_missing_value = "true", action = clap::ArgAction::Set, value_name = "true|false")]
        outbound_authorized: Option<bool>,
    },
}

#[derive(Subcommand)]
enum MaintenanceCommands {
    /// Pause all derived processing including analysis dispatch
    PauseDerived,
    /// Resume derived processing
    ResumeDerived,
    /// Pause outbox and index consumption while analysis dispatch continues
    PauseIndex,
    /// Resume outbox and index consumption
    ResumeIndex,
}

#[derive(Subcommand)]
enum PreviewCommands {
    /// Compute a preview manifest and optionally write its PNG to a local file
    Get {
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
        #[arg(long, value_name = "checkerboard|light|dark")]
        background: Option<String>,
        #[arg(long)]
        columns: Option<u32>,
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Read a preview (draft or committed) and optionally write its PNG locally
    Read {
        #[arg(long)]
        preview_id: String,
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
}

struct CliError {
    message: String,
    exit_code: u8,
}

impl CliError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: 1,
        }
    }

    fn with_code(message: impl Into<String>, exit_code: u8) -> Self {
        Self {
            message: message.into(),
            exit_code,
        }
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<std::io::Error> for CliError {
    fn from(error: std::io::Error) -> Self {
        CliError::new(format!("I/O error: {error}"))
    }
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            let _ = error.print();
            return ExitCode::from(if error.use_stderr() { 2 } else { 0 });
        }
    };
    let runtime_dir = resolve_runtime_dir(&cli.runtime_dir);
    match run(cli, runtime_dir) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("shiori: {}", error.message);
            ExitCode::from(error.exit_code)
        }
    }
}

fn run(cli: Cli, runtime_dir: PathBuf) -> Result<(), CliError> {
    match cli.command {
        Commands::Core { command } => match command {
            CoreCommands::Start {
                library,
                foreground,
            } => cmd_core_start(&runtime_dir, cli.json, &library, foreground),
            CoreCommands::Status => cmd_core_status(&runtime_dir, cli.json),
            CoreCommands::Stop => cmd_core_stop(&runtime_dir, cli.json),
        },
        Commands::ImportRoot { command } => match command {
            ImportRootCommands::Add { path, label } => {
                cmd_import_root_add(&runtime_dir, cli.json, path, label)
            }
            ImportRootCommands::List => cmd_import_root_list(&runtime_dir, cli.json),
            ImportRootCommands::Remove { root_id } => {
                cmd_import_root_remove(&runtime_dir, cli.json, root_id)
            }
        },
        Commands::Import { command } => match command {
            ImportCommands::Plan { root_id, manifest } => {
                cmd_import_plan(&runtime_dir, cli.json, root_id, manifest)
            }
            ImportCommands::Commit { draft_id, wait } => {
                cmd_import_commit(&runtime_dir, cli.json, draft_id, wait)
            }
        },
        Commands::Job { command } => match command {
            JobCommands::Get { job_id } => cmd_job_get(&runtime_dir, cli.json, job_id),
            JobCommands::List {
                status,
                kind,
                limit,
                cursor,
            } => cmd_job_list(&runtime_dir, cli.json, status, kind, limit, cursor),
        },
        Commands::Analysis { command } => cmd_analysis(&runtime_dir, cli.json, command),
        Commands::Maintenance { command } => cmd_maintenance(&runtime_dir, cli.json, command),
        Commands::Metadata { command } => cmd_metadata(&runtime_dir, cli.json, command),
        Commands::Collection { command } => cmd_collection(&runtime_dir, cli.json, command),
        Commands::FieldPolicy { command } => cmd_field_policy(&runtime_dir, cli.json, command),
        Commands::TagPromotion { command } => cmd_tag_promotion(&runtime_dir, cli.json, command),
        Commands::ControlledTerms { command } => {
            cmd_controlled_terms(&runtime_dir, cli.json, command)
        }
        Commands::Audit { command } => cmd_audit(&runtime_dir, cli.json, command),
        Commands::Search {
            query,
            filters,
            filters_file,
            limit,
            result_level,
            cursor,
            collections,
            series,
            missing_fields,
        } => cmd_search(
            &runtime_dir,
            cli.json,
            SearchArgs {
                query,
                filters,
                filters_file,
                limit,
                result_level,
                cursor,
                collections,
                series,
                missing_fields,
            },
        ),
        Commands::Preview { command } => match command {
            PreviewCommands::Get {
                asset_id,
                version_id,
                kind,
                sequence,
                frame_key,
                background,
                columns,
                output,
            } => cmd_preview_get(
                &runtime_dir,
                cli.json,
                PreviewGetArgs {
                    asset_id,
                    version_id,
                    kind,
                    sequence,
                    frame_key,
                    background,
                    columns,
                    output,
                },
            ),
            PreviewCommands::Read { preview_id, output } => {
                cmd_preview_read(&runtime_dir, cli.json, preview_id, output)
            }
        },
        Commands::Session { command } => match command {
            SessionCommands::Issue {
                subject,
                adapter,
                client,
                tier,
                ttl_seconds,
                label,
                principal_kind,
            } => cmd_session_issue(
                &runtime_dir,
                cli.json,
                IssueArgs {
                    subject,
                    adapter,
                    client,
                    tier,
                    ttl_seconds,
                    label,
                    principal_kind,
                },
            ),
            SessionCommands::List { exclude_revoked } => {
                cmd_session_list(&runtime_dir, cli.json, exclude_revoked)
            }
            SessionCommands::Refresh {
                session_id,
                ttl_seconds,
            } => cmd_session_refresh(&runtime_dir, cli.json, session_id, ttl_seconds),
            SessionCommands::SetTier { session_id, tier } => {
                cmd_session_set_tier(&runtime_dir, cli.json, session_id, tier)
            }
            SessionCommands::Revoke { session_id } => {
                cmd_session_revoke(&runtime_dir, cli.json, session_id)
            }
        },
    }
}

fn resolve_runtime_dir(explicit: &Option<PathBuf>) -> PathBuf {
    if let Some(dir) = explicit {
        return std::path::absolute(dir).unwrap_or_else(|_| dir.clone());
    }
    if let Some(dir) = std::env::var_os("SHIORI_RUNTIME_DIR")
        && !dir.is_empty()
    {
        let path = PathBuf::from(dir);
        return std::path::absolute(&path).unwrap_or(path);
    }
    default_runtime_dir()
}

fn default_runtime_dir() -> PathBuf {
    #[cfg(unix)]
    {
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR")
            && !dir.is_empty()
        {
            return PathBuf::from(dir).join("shiori");
        }
        let uid = unsafe { libc::getuid() };
        PathBuf::from("/tmp").join(format!("shiori-{uid}"))
    }
    #[cfg(windows)]
    {
        if let Some(dir) = std::env::var_os("LOCALAPPDATA")
            && !dir.is_empty()
        {
            return PathBuf::from(dir).join("Shiori").join("runtime");
        }
        std::env::temp_dir().join("shiori-runtime")
    }
}

fn ensure_runtime_dir(runtime_dir: &Path) -> Result<(), CliError> {
    fs::create_dir_all(runtime_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = fs::metadata(runtime_dir)?;
        if metadata.permissions().mode() & 0o777 != 0o700 {
            fs::set_permissions(runtime_dir, fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

fn core_binary() -> Result<PathBuf, CliError> {
    if let Some(binary) = std::env::var_os("SHIORI_CORE_BIN") {
        let path = PathBuf::from(binary);
        if !path.is_file() {
            return Err(CliError::new(format!(
                "SHIORI_CORE_BIN does not point to a file: {}",
                path.display()
            )));
        }
        return Ok(path);
    }
    let exe = std::env::current_exe()?;
    let file_name = if cfg!(windows) {
        "shiori-core.exe"
    } else {
        "shiori-core"
    };
    let parent = exe.parent().unwrap_or_else(|| Path::new("."));
    let sibling = parent.join(file_name);
    if sibling.is_file() {
        Ok(sibling)
    } else {
        Err(CliError::new(format!(
            "could not find shiori-core next to {}; set SHIORI_CORE_BIN",
            exe.display()
        )))
    }
}

fn print_json(value: &Value) -> Result<(), CliError> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
    println!("{text}");
    Ok(())
}

fn client_error_message(error: ClientError) -> String {
    match error {
        ClientError::Api(api) => {
            if let Some(reason) = api.details.get("reason").and_then(Value::as_str) {
                format!("{}: {} ({reason})", api.code, api.message)
            } else {
                format!("{}: {}", api.code, api.message)
            }
        }
        other => other.to_string(),
    }
}

fn read_log_tail(path: &Path, max_bytes: u64) -> String {
    let Ok(mut file) = fs::File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    let start = len.saturating_sub(max_bytes);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut buffer = Vec::new();
    if file.read_to_end(&mut buffer).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&buffer);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lines: Vec<&str> = trimmed.lines().collect();
    let start_line = lines.len().saturating_sub(5);
    lines[start_line..].join(" | ")
}

fn cmd_core_start(
    runtime_dir: &Path,
    json_output: bool,
    library: &Path,
    foreground: bool,
) -> Result<(), CliError> {
    let library = std::path::absolute(library).unwrap_or_else(|_| library.to_path_buf());
    let runtime = std::path::absolute(runtime_dir).unwrap_or_else(|_| runtime_dir.to_path_buf());
    let binary = core_binary()?;

    if foreground {
        let status = Command::new(&binary)
            .arg("--library")
            .arg(&library)
            .arg("--runtime-dir")
            .arg(&runtime)
            .status()
            .map_err(|error| {
                CliError::new(format!("failed to start Core foreground process: {error}"))
            })?;
        if status.success() {
            return Ok(());
        }
        return Err(CliError::with_code(
            format!("Core exited with {status}"),
            status.code().unwrap_or(1).clamp(1, 255) as u8,
        ));
    }

    ensure_runtime_dir(&runtime)?;
    let log_path = runtime.join("core.log");
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let log_file = options.open(&log_path)?;
    let log_stdout = log_file.try_clone()?;

    let mut command = Command::new(&binary);
    command
        .arg("--library")
        .arg(&library)
        .arg("--runtime-dir")
        .arg(&runtime)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_stdout))
        .stderr(Stdio::from(log_file));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }

    let mut child = command
        .spawn()
        .map_err(|error| CliError::new(format!("failed to start {}: {error}", binary.display())))?;
    let pid = child.id();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait()? {
            let tail = read_log_tail(&log_path, 4096);
            let detail = if tail.is_empty() {
                String::new()
            } else {
                format!(": {tail}")
            };
            return Err(CliError::with_code(
                format!("Core exited before becoming ready ({status}){detail}"),
                status.code().unwrap_or(1).clamp(1, 255) as u8,
            ));
        }
        let connected =
            ApiClient::connect_admin(&runtime).and_then(|mut client| client.admin_server_info());
        if let Ok(info) = connected {
            if json_output {
                let mut value = serde_json::to_value(&info)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                if let Some(object) = value.as_object_mut() {
                    object.insert("started".to_string(), Value::Bool(true));
                    object.insert("pid".to_string(), Value::from(pid));
                }
                print_json(&value)?;
            } else {
                println!("Core started (pid {pid})");
                println!("Library ID: {}", info.server.library_id);
                println!("Library: {}", info.library_path);
                println!("Runtime: {}", info.runtime_dir);
            }
            drop(child);
            return Ok(());
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let tail = read_log_tail(&log_path, 4096);
            let detail = if tail.is_empty() {
                String::new()
            } else {
                format!(": {tail}")
            };
            return Err(CliError::new(format!(
                "timed out waiting for Core to become ready{detail}"
            )));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn cmd_core_status(runtime_dir: &Path, json_output: bool) -> Result<(), CliError> {
    let connection =
        ApiClient::connect_admin(runtime_dir).and_then(|mut client| client.admin_server_info());
    match connection {
        Ok(info) => {
            if json_output {
                let value = serde_json::to_value(&info)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!("Core is running");
                println!("Library ID: {}", info.server.library_id);
                println!("Library: {}", info.library_path);
                println!("Runtime: {}", info.runtime_dir);
                println!(
                    "Version: {} (schema {})",
                    info.server.server_version, info.server.library_schema_version
                );
                println!("Started: {}", info.server.started_at);
            }
            Ok(())
        }
        Err(error) => {
            if json_output {
                print_json(&json!({ "running": false }))?;
            }
            Err(CliError::with_code(
                format!("Core is not running ({})", client_error_message(error)),
                1,
            ))
        }
    }
}

fn endpoint_present(runtime_dir: &Path) -> bool {
    #[cfg(unix)]
    {
        runtime_dir.join("admin.sock").exists()
    }
    #[cfg(windows)]
    {
        runtime_dir.join("admin.pipe").exists()
    }
}

fn cmd_core_stop(runtime_dir: &Path, json_output: bool) -> Result<(), CliError> {
    let mut client = ApiClient::connect_admin(runtime_dir).map_err(|error| {
        CliError::new(format!(
            "Core is not running ({})",
            client_error_message(error)
        ))
    })?;
    let result = client
        .admin_shutdown()
        .map_err(|error| CliError::new(client_error_message(error)))?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while endpoint_present(runtime_dir) {
        if Instant::now() >= deadline {
            return Err(CliError::new(
                "timed out waiting for Core endpoints to disappear",
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if json_output {
        print_json(&json!({
            "stopped": true,
            "shutting_down": result.shutting_down,
        }))?;
    } else {
        println!("Core stopped");
    }
    Ok(())
}

struct IssueArgs {
    subject: String,
    adapter: String,
    client: Option<String>,
    tier: String,
    ttl_seconds: Option<u64>,
    label: Option<String>,
    principal_kind: String,
}

fn parse_tier(text: &str) -> Result<CapabilityTier, CliError> {
    match text {
        "read_only" => Ok(CapabilityTier::ReadOnly),
        "metadata_write" => Ok(CapabilityTier::MetadataWrite),
        "full_content_write" => Ok(CapabilityTier::FullContentWrite),
        other => Err(CliError::with_code(
            format!(
                "invalid tier `{other}` (expected read_only, metadata_write or full_content_write)"
            ),
            2,
        )),
    }
}

fn capability_tier_name(tier: CapabilityTier) -> &'static str {
    match tier {
        CapabilityTier::ReadOnly => "read_only",
        CapabilityTier::MetadataWrite => "metadata_write",
        CapabilityTier::FullContentWrite => "full_content_write",
    }
}

fn session_status_name(status: SessionStatus) -> &'static str {
    match status {
        SessionStatus::Active => "active",
        SessionStatus::Expired => "expired",
        SessionStatus::Revoked => "revoked",
    }
}

fn asset_class_name(class: AssetClass) -> &'static str {
    match class {
        AssetClass::StaticImage => "static_image",
        AssetClass::FrameSequence => "frame_sequence",
    }
}

fn preview_kind_name(kind: PreviewKind) -> &'static str {
    match kind {
        PreviewKind::Frame => "frame",
        PreviewKind::ContactSheet => "contact_sheet",
        PreviewKind::Filmstrip => "filmstrip",
        PreviewKind::SlotOverlay => "slot_overlay",
    }
}

fn preview_background_name(background: PreviewBackground) -> &'static str {
    match background {
        PreviewBackground::Checkerboard => "checkerboard",
        PreviewBackground::Light => "light",
        PreviewBackground::Dark => "dark",
    }
}

fn parse_principal_kind(text: &str) -> Result<PrincipalKind, CliError> {
    match text {
        "ai" => Ok(PrincipalKind::Ai),
        "human" => Ok(PrincipalKind::Human),
        other => Err(CliError::with_code(
            format!("invalid principal kind `{other}` (expected ai or human)"),
            2,
        )),
    }
}

fn admin_client(runtime_dir: &Path) -> Result<ApiClient, CliError> {
    ApiClient::connect_admin(runtime_dir)
        .map_err(|error| CliError::new(client_error_message(error)))
}

fn cmd_session_issue(
    runtime_dir: &Path,
    json_output: bool,
    args: IssueArgs,
) -> Result<(), CliError> {
    let tier = parse_tier(&args.tier)?;
    let kind = parse_principal_kind(&args.principal_kind)?;
    let params = IssueSessionParams {
        principal: PrincipalRef {
            kind,
            id: args.subject,
            display_name: args.label,
        },
        adapter: args.adapter,
        client_name: args.client,
        tier: Some(tier),
        scope: None,
        ttl_seconds: args.ttl_seconds,
        quota: None,
    };
    let mut client = admin_client(runtime_dir)?;
    let result = client
        .admin_session_issue(&params)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        println!("Session issued: {}", result.session.session_id);
        println!("Principal: {}", result.session.principal.id);
        println!("Tier: {}", capability_tier_name(result.session.tier));
        println!("Expires: {}", result.session.expires_at);
        println!();
        println!("Token (shown once, copy it now):");
        println!("{}", result.token);
    }
    Ok(())
}

fn cmd_session_list(
    runtime_dir: &Path,
    json_output: bool,
    exclude_revoked: bool,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let params = SessionListParams {
        include_revoked: if exclude_revoked { Some(false) } else { None },
    };
    let result = client
        .admin_session_list(&params)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else if result.sessions.is_empty() {
        println!("No sessions");
    } else {
        for session in result.sessions {
            println!(
                "{}  {}  {}  {}  {}  expires {}",
                session.session_id,
                session_status_name(session.status),
                capability_tier_name(session.tier),
                session.adapter,
                session.principal.id,
                session.expires_at
            );
        }
    }
    Ok(())
}

fn cmd_session_refresh(
    runtime_dir: &Path,
    json_output: bool,
    session_id: String,
    ttl_seconds: Option<u64>,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let params = RefreshSessionParams {
        session_id,
        ttl_seconds,
    };
    let result = client
        .admin_session_refresh(&params, None)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        println!(
            "Session {} expires {}",
            result.session.session_id, result.session.expires_at
        );
    }
    Ok(())
}

fn cmd_session_set_tier(
    runtime_dir: &Path,
    json_output: bool,
    session_id: String,
    tier: String,
) -> Result<(), CliError> {
    let tier = parse_tier(&tier)?;
    let mut client = admin_client(runtime_dir)?;
    let params = SetTierParams { session_id, tier };
    let result = client
        .admin_session_set_tier(&params, None)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        println!(
            "Session {} tier changed to {}",
            result.session.session_id,
            capability_tier_name(result.session.tier)
        );
    }
    Ok(())
}

fn cmd_session_revoke(
    runtime_dir: &Path,
    json_output: bool,
    session_id: String,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let params = RevokeSessionParams { session_id };
    let result = client
        .admin_session_revoke(&params, None)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        println!(
            "Session {} revoked at {}",
            result.session_id, result.revoked_at
        );
    }
    Ok(())
}

fn parse_preview_kind(text: &str) -> Result<PreviewKind, CliError> {
    match text {
        "frame" => Ok(PreviewKind::Frame),
        "contact_sheet" => Ok(PreviewKind::ContactSheet),
        "filmstrip" => Ok(PreviewKind::Filmstrip),
        "slot_overlay" => Ok(PreviewKind::SlotOverlay),
        other => Err(CliError::with_code(
            format!(
                "invalid preview kind `{other}` (expected frame, contact_sheet, filmstrip or slot_overlay)"
            ),
            2,
        )),
    }
}

fn parse_preview_background(text: &str) -> Result<PreviewBackground, CliError> {
    match text {
        "checkerboard" => Ok(PreviewBackground::Checkerboard),
        "light" => Ok(PreviewBackground::Light),
        "dark" => Ok(PreviewBackground::Dark),
        other => Err(CliError::with_code(
            format!("invalid preview background `{other}` (expected checkerboard, light or dark)"),
            2,
        )),
    }
}

fn decode_base64_std(input: &str) -> Result<Vec<u8>, CliError> {
    fn value(byte: u8) -> Option<u32> {
        match byte {
            b'A'..=b'Z' => Some((byte - b'A') as u32),
            b'a'..=b'z' => Some((byte - b'a' + 26) as u32),
            b'0'..=b'9' => Some((byte - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut output = Vec::new();
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for &byte in input.as_bytes() {
        if matches!(byte, b' ' | b'\n' | b'\r' | b'\t') {
            continue;
        }
        if byte == b'=' {
            break;
        }
        let Some(part) = value(byte) else {
            return Err(CliError::new("response contains invalid base64 data"));
        };
        buffer = (buffer << 6) | part;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((buffer >> bits) as u8);
            buffer &= (1u32 << bits).wrapping_sub(1);
        }
    }
    Ok(output)
}

fn write_local_file(path: &Path, bytes: &[u8]) -> Result<(), CliError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, bytes)?;
    Ok(())
}

fn cmd_import_root_add(
    runtime_dir: &Path,
    json_output: bool,
    path: String,
    label: Option<String>,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let result = client
        .admin_import_root_add(&AddImportRootParams { path, label }, None)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        println!("Root {} added: {}", result.root.root_id, result.root.path);
        if let Some(label) = &result.root.label {
            println!("Label: {label}");
        }
    }
    Ok(())
}

fn cmd_import_root_list(runtime_dir: &Path, json_output: bool) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let result = client
        .admin_import_root_list()
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else if result.roots.is_empty() {
        println!("No import roots");
    } else {
        for root in result.roots {
            let label = root.label.unwrap_or_default();
            println!(
                "{}  {}  label={}  added={}",
                root.root_id, root.path, label, root.added_at
            );
        }
    }
    Ok(())
}

fn cmd_import_root_remove(
    runtime_dir: &Path,
    json_output: bool,
    root_id: String,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let result = client
        .admin_import_root_remove(&RemoveImportRootParams { root_id }, None)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        println!("Root {} removed", result.root_id);
    }
    Ok(())
}

fn cmd_import_plan(
    runtime_dir: &Path,
    json_output: bool,
    root_id: String,
    manifest_path: PathBuf,
) -> Result<(), CliError> {
    let manifest_bytes = fs::read(&manifest_path).map_err(|error| {
        CliError::new(format!(
            "failed to read manifest {}: {error}",
            manifest_path.display()
        ))
    })?;
    let manifest: Value = serde_json::from_slice(&manifest_bytes)
        .map_err(|error| CliError::new(format!("manifest is not valid JSON: {error}")))?;
    let mut client = admin_client(runtime_dir)?;
    let value = client
        .call_value(
            "assets.import.plan",
            json!({ "root_id": root_id, "manifest": manifest }),
            None,
        )
        .map_err(|error| CliError::new(client_error_message(error)))?;
    let result: ImportPlanResult = serde_json::from_value(value.clone())
        .map_err(|error| CliError::new(format!("failed to decode plan result: {error}")))?;
    if json_output {
        print_json(&value)?;
    } else {
        println!("Draft: {} (expires {})", result.draft_id, result.expires_at);
        println!(
            "Status: {} (success {}, failure {})",
            result.status.as_str(),
            result.success_count,
            result.failure_count
        );
        for item in &result.items {
            if item.ok {
                println!("[{:>3}] ok   {}", item.index, item.source);
                if let Some(error) = &item.error {
                    println!(
                        "        error: {}",
                        client_error_message(ClientError::Api(error.clone()))
                    );
                }
                for warning in &item.warnings {
                    println!("        warning {}: {}", warning.code, warning.message);
                }
                if let Some(draft) = &item.draft {
                    println!(
                        "        {} sha={} bytes={} slots={} sequences={}",
                        asset_class_name(draft.asset_class),
                        draft.source_sha256,
                        draft.size_bytes,
                        draft.frame_structure_summary.slot_count,
                        draft.sequences.len()
                    );
                    for preview in &draft.draft_previews {
                        println!(
                            "        preview {} kind={} {}x{} frames={}",
                            preview.preview_id,
                            preview_kind_name(preview.kind),
                            preview.width,
                            preview.height,
                            preview.frames.len()
                        );
                    }
                }
            } else {
                println!("[{:>3}] FAIL {}", item.index, item.source);
                if let Some(error) = &item.error {
                    println!(
                        "        error: {}",
                        client_error_message(ClientError::Api(error.clone()))
                    );
                }
                for warning in &item.warnings {
                    println!("        warning {}: {}", warning.code, warning.message);
                }
            }
        }
    }
    if result.status == shiori_api::BatchStatus::Failed {
        return Err(CliError::new("import plan failed: all items failed"));
    }
    Ok(())
}

fn print_job_human(job: &JobView) {
    println!("Job: {}", job.job_id);
    println!("Kind: {}", job.kind.as_str());
    println!("Status: {}", job.status.as_str());
    println!(
        "Progress: {}/{}",
        job.progress.completed, job.progress.total
    );
    println!("Attempts: {}", job.attempts);
    println!(
        "Owner: {} library_visible={}",
        job.owner.kind.as_str(),
        job.library_visible
    );
    if let Some(started) = &job.started_at {
        println!("Started: {started}");
    }
    if let Some(finished) = &job.finished_at {
        println!("Finished: {finished}");
    }
    if let Some(result) = &job.result {
        let text = serde_json::to_string_pretty(result).unwrap_or_default();
        println!("Result:\n{text}");
    }
    if let Some(error) = &job.error {
        println!(
            "Error: {}",
            client_error_message(ClientError::Api(error.clone()))
        );
    }
}

fn cmd_import_commit(
    runtime_dir: &Path,
    json_output: bool,
    draft_id: String,
    wait: bool,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let result: ImportCommitResult = client
        .assets_import_commit(&ImportCommitParams { draft_id }, None)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if wait {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let job = client
                .jobs_get(&GetJobParams {
                    job_id: result.job_id.clone(),
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if job.status.is_terminal() || Instant::now() >= deadline {
                if json_output {
                    let value = serde_json::to_value(&job)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    print_job_human(&job);
                }
                if !job.status.is_terminal() {
                    return Err(CliError::with_code("timed out waiting for job", 1));
                }
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        println!("Job queued: {}", result.job_id);
        println!("Draft: {}", result.draft_id);
        println!("Status: {}", result.status.as_str());
    }
    Ok(())
}

fn cmd_job_get(runtime_dir: &Path, json_output: bool, job_id: String) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let job = client
        .jobs_get(&GetJobParams { job_id })
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&job)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        print_job_human(&job);
    }
    Ok(())
}

struct PreviewGetArgs {
    asset_id: String,
    version_id: Option<String>,
    kind: String,
    sequence: Option<String>,
    frame_key: Option<String>,
    background: Option<String>,
    columns: Option<u32>,
    output: Option<PathBuf>,
}

fn preview_manifest_human(manifest: &PreviewManifest) {
    println!("Preview: {}", manifest.preview_id);
    println!("Kind: {}", preview_kind_name(manifest.kind));
    println!("Asset: {}", manifest.asset_id);
    println!("Version: {}", manifest.version_id);
    if let Some(sequence) = &manifest.sequence {
        println!("Sequence: {sequence}");
    }
    println!(
        "Background: {}  Size: {}x{}  Frames: {}",
        preview_background_name(manifest.background),
        manifest.width,
        manifest.height,
        manifest.frames.len()
    );
    println!(
        "Processor: {}@{}",
        manifest.processor.id, manifest.processor.version
    );
    for frame in &manifest.frames {
        println!(
            "  #{} {} empty={} source=({},{},{},{}) preview=({},{},{},{})",
            frame.label,
            frame.frame_key,
            frame.empty,
            frame.source_rect.x,
            frame.source_rect.y,
            frame.source_rect.width,
            frame.source_rect.height,
            frame.preview_rect.x,
            frame.preview_rect.y,
            frame.preview_rect.width,
            frame.preview_rect.height
        );
    }
}

fn cmd_preview_get(
    runtime_dir: &Path,
    json_output: bool,
    args: PreviewGetArgs,
) -> Result<(), CliError> {
    let kind = parse_preview_kind(&args.kind)?;
    let background = match args.background.as_deref() {
        Some(text) => Some(parse_preview_background(text)?),
        None => None,
    };
    let mut client = admin_client(runtime_dir)?;
    let params = PreviewsGetParams {
        asset_id: args.asset_id,
        version_id: args.version_id,
        kind,
        sequence: args.sequence,
        frame_key: args.frame_key,
        background,
        columns: args.columns,
    };
    let manifest = client
        .previews_get(&params)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if let Some(output) = &args.output {
        let read = client
            .previews_read(&PreviewReadParams {
                preview_id: manifest.preview_id.clone(),
            })
            .map_err(|error| CliError::new(client_error_message(error)))?;
        let bytes = decode_base64_std(&read.data_base64)?;
        write_local_file(output, &bytes)?;
    }
    if json_output {
        let value = serde_json::to_value(&manifest)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        preview_manifest_human(&manifest);
        if let Some(output) = &args.output {
            println!("Wrote PNG to {}", output.display());
        }
    }
    Ok(())
}

fn cmd_preview_read(
    runtime_dir: &Path,
    json_output: bool,
    preview_id: String,
    output: Option<PathBuf>,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let result: PreviewReadResult = client
        .previews_read(&PreviewReadParams { preview_id })
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if let Some(output) = &output {
        let bytes = decode_base64_std(&result.data_base64)?;
        write_local_file(output, &bytes)?;
    }
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        preview_manifest_human(&result.preview);
        println!(
            "PNG: {} bytes, sha256 {}",
            result.byte_length, result.image_sha256
        );
        if let Some(output) = &output {
            println!("Wrote PNG to {}", output.display());
        } else {
            println!("Use --output <path> to save the PNG, or --json for base64 data");
        }
    }
    Ok(())
}

fn parse_batch_class(value: &str) -> Result<AssetClass, String> {
    match value {
        "frame_sequence" => Ok(AssetClass::FrameSequence),
        "static_image" => Ok(AssetClass::StaticImage),
        _ => Err("expected static_image or frame_sequence".to_owned()),
    }
}

fn parse_task_kind_arg(value: &str) -> Result<TaskKind, CliError> {
    match value {
        "semantic_analysis" => Ok(TaskKind::SemanticAnalysis),
        "text_embedding" => Ok(TaskKind::TextEmbedding),
        "visual_embedding" => Ok(TaskKind::VisualEmbedding),
        "ocr" => Ok(TaskKind::Ocr),
        other => Err(CliError::new(format!(
            "unknown task_kind `{other}`; expected semantic_analysis, text_embedding, visual_embedding or ocr"
        ))),
    }
}

fn parse_provider_kind(value: &str) -> Result<AnalysisProviderKind, CliError> {
    match value {
        "http_json" => Ok(AnalysisProviderKind::HttpJson),
        other => Err(CliError::new(format!(
            "unknown provider kind `{other}`; expected http_json"
        ))),
    }
}

fn parse_trigger(value: &str) -> Result<AnalysisTrigger, CliError> {
    match value {
        "auto" => Ok(AnalysisTrigger::Auto),
        "manual" => Ok(AnalysisTrigger::Manual),
        "scheduled" => Ok(AnalysisTrigger::Scheduled),
        other => Err(CliError::new(format!(
            "unknown trigger `{other}`; expected auto, manual or scheduled"
        ))),
    }
}

fn parse_windows(values: &[String]) -> Result<Vec<AnalysisWindow>, CliError> {
    let mut windows = Vec::with_capacity(values.len());
    for value in values {
        let Some((start, end)) = value.split_once('-') else {
            return Err(CliError::new(format!(
                "window `{value}` must use HH:MM-HH:MM"
            )));
        };
        windows.push(AnalysisWindow {
            start_local: start.to_string(),
            end_local: end.to_string(),
        });
    }
    Ok(windows)
}

fn print_policy_human(policy: &AnalysisPolicy) {
    let windows = policy
        .windows
        .as_deref()
        .map(|windows| {
            windows
                .iter()
                .map(|window| format!("{}-{}", window.start_local, window.end_local))
                .collect::<Vec<_>>()
                .join(",")
        })
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "-".to_string());
    println!(
        "{} enabled={} trigger={} windows={} outbound_authorized={} provider_id={}",
        policy.task_kind.as_str(),
        policy.enabled,
        policy.trigger.as_str(),
        windows,
        policy.outbound_authorized,
        policy.provider_id.as_deref().unwrap_or("-")
    );
}

fn cmd_maintenance(
    runtime_dir: &Path,
    json_output: bool,
    command: MaintenanceCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        MaintenanceCommands::PauseDerived => {
            let result = client
                .admin_maintenance_pause_derived(None)
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!("derived_paused={}", result.derived_paused);
            }
        }
        MaintenanceCommands::ResumeDerived => {
            let result = client
                .admin_maintenance_resume_derived(None)
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!("derived_paused={}", result.derived_paused);
            }
        }
        MaintenanceCommands::PauseIndex => {
            let result = client
                .admin_maintenance_pause_index(None)
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!("index_paused={}", result.index_paused);
            }
        }
        MaintenanceCommands::ResumeIndex => {
            let result = client
                .admin_maintenance_resume_index(None)
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!("index_paused={}", result.index_paused);
            }
        }
    }
    Ok(())
}

fn cmd_analysis(
    runtime_dir: &Path,
    json_output: bool,
    command: AnalysisCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        AnalysisCommands::Provider { command } => match command {
            AnalysisProviderCommands::Set {
                provider_id,
                kind,
                endpoint,
                model,
                version,
                capabilities,
                cost_cents_per_call,
                api_key_env,
                enabled,
            } => {
                let capabilities = capabilities
                    .iter()
                    .map(|value| match value.as_str() {
                        "multimodal_rerank" => Ok(TaskKind::MultimodalRerank),
                        _ => parse_task_kind_arg(value),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let params = SetAnalysisProviderParams {
                    provider_id,
                    kind: parse_provider_kind(&kind)?,
                    endpoint,
                    model,
                    version,
                    capabilities,
                    cost_cents_per_call,
                    api_key_env,
                    enabled,
                };
                let result = client
                    .analysis_provider_set(&params, None)
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    println!(
                        "Provider {} configured: {} {}@{} enabled={} cost={}c",
                        result.provider.provider_id,
                        result.provider.kind.as_str(),
                        result.provider.model,
                        result.provider.version,
                        result.provider.enabled,
                        result.provider.cost_cents_per_call
                    );
                }
                Ok(())
            }
            AnalysisProviderCommands::List => {
                let result = client
                    .analysis_provider_list()
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else if result.providers.is_empty() {
                    println!("No analysis providers configured");
                } else {
                    for provider in &result.providers {
                        let capabilities = provider
                            .capabilities
                            .iter()
                            .map(|capability| capability.as_str())
                            .collect::<Vec<_>>()
                            .join(",");
                        println!(
                            "{} kind={} {}@{} capabilities={} cost={}c enabled={} api_key_env={}",
                            provider.provider_id,
                            provider.kind.as_str(),
                            provider.model,
                            provider.version,
                            capabilities,
                            provider.cost_cents_per_call,
                            provider.enabled,
                            provider.api_key_env.as_deref().unwrap_or("-")
                        );
                    }
                }
                Ok(())
            }
            AnalysisProviderCommands::Remove { provider_id } => {
                let result = client
                    .analysis_provider_remove(&RemoveAnalysisProviderParams { provider_id }, None)
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    println!("Provider {} removed={}", result.provider_id, result.removed);
                }
                Ok(())
            }
        },
        AnalysisCommands::Settings { command } => match command {
            AnalysisSettingsCommands::Get => {
                let settings = client
                    .analysis_settings_get()
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&settings)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    println!("Timezone: {}", settings.timezone);
                    println!("Daily budget: {} cents", settings.daily_budget_cents);
                    println!("Max concurrency: {}", settings.max_concurrency);
                }
                Ok(())
            }
            AnalysisSettingsCommands::Set {
                timezone,
                daily_budget_cents,
                max_concurrency,
            } => {
                let params = SetAnalysisSettingsParams {
                    timezone,
                    daily_budget_cents,
                    max_concurrency,
                };
                let settings = client
                    .analysis_settings_set(&params, None)
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&settings)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    println!(
                        "Timezone: {}  Daily budget: {} cents  Max concurrency: {}",
                        settings.timezone, settings.daily_budget_cents, settings.max_concurrency
                    );
                }
                Ok(())
            }
        },
        AnalysisCommands::Policy { command } => match command {
            AnalysisPolicyCommands::Get { task_kind } => {
                let policy = client
                    .analysis_policy_get(&GetAnalysisPolicyParams {
                        task_kind: parse_task_kind_arg(&task_kind)?,
                    })
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&policy)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    print_policy_human(&policy);
                }
                Ok(())
            }
            AnalysisPolicyCommands::List => {
                let result: AnalysisPolicyListResult = client
                    .analysis_policy_list()
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    for policy in &result.policies {
                        print_policy_human(policy);
                    }
                }
                Ok(())
            }
            AnalysisPolicyCommands::Set {
                task_kind,
                enabled,
                trigger,
                windows,
                provider_id,
                outbound_authorized,
            } => {
                let task_kind = parse_task_kind_arg(&task_kind)?;
                let trigger = parse_trigger(&trigger)?;
                let windows = if windows.is_empty() {
                    None
                } else {
                    Some(parse_windows(&windows)?)
                };
                let params = AnalysisPolicy {
                    task_kind,
                    enabled: enabled.unwrap_or(false),
                    trigger,
                    windows,
                    provider_id,
                    outbound_authorized: outbound_authorized.unwrap_or(false),
                };
                let policy = client
                    .analysis_policy_set(&params, None)
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&policy)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    print_policy_human(&policy);
                }
                Ok(())
            }
        },
        AnalysisCommands::Preview {
            task_kind,
            asset_ids,
            asset_class,
            collection_id,
            retry_failed,
        } => {
            let task_kind = parse_task_kind_arg(&task_kind)?;
            let result: AnalysisBatchPreviewResult = if let Some(asset_class) = asset_class {
                client.analysis_batch_preview_by_class(&AnalysisBatchByClassParams {
                    task_kind,
                    asset_class,
                    retry_failed: Some(retry_failed),
                })
            } else {
                client.analysis_batch_preview(&AnalysisBatchParams {
                    task_kind,
                    asset_ids: (!asset_ids.is_empty()).then_some(asset_ids),
                    asset_class: None,
                    collection_id,
                    retry_failed: Some(retry_failed),
                })
            }
            .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!("Task: {}", result.task_kind.as_str());
                println!(
                    "Eligible assets: {}  pending units: {}  reusable: {}  restricted: {}",
                    result.eligible_assets,
                    result.pending_units,
                    result.reusable_units,
                    result.restricted_units
                );
                println!(
                    "Estimated calls: {}  estimated cost: {} cents",
                    result.estimated_calls, result.estimated_cost_cents
                );
                if let Some(reason) = &result.wait_reason {
                    println!("Wait reason: {reason}");
                }
                for excluded in &result.excluded {
                    println!("Excluded {} ({})", excluded.asset_id, excluded.reason);
                }
            }
            Ok(())
        }
        AnalysisCommands::Submit {
            task_kind,
            asset_ids,
            asset_class,
            collection_id,
            retry_failed,
            wait,
            idempotency_key,
        } => {
            let task_kind = parse_task_kind_arg(&task_kind)?;
            let result: AnalysisBatchSubmitResult = if let Some(asset_class) = asset_class {
                client.analysis_batch_submit_by_class(
                    &AnalysisBatchByClassParams {
                        task_kind,
                        asset_class,
                        retry_failed: Some(retry_failed),
                    },
                    idempotency_key.as_deref(),
                )
            } else {
                client.analysis_batch_submit(
                    &AnalysisBatchParams {
                        task_kind,
                        asset_ids: (!asset_ids.is_empty()).then_some(asset_ids),
                        asset_class: None,
                        collection_id,
                        retry_failed: Some(retry_failed),
                    },
                    idempotency_key.as_deref(),
                )
            }
            .map_err(|error| CliError::new(client_error_message(error)))?;
            if wait {
                let deadline = Instant::now() + Duration::from_secs(60);
                loop {
                    let job = client
                        .jobs_get(&GetJobParams {
                            job_id: result.job_id.clone(),
                        })
                        .map_err(|error| CliError::new(client_error_message(error)))?;
                    if job.status.is_terminal() || Instant::now() >= deadline {
                        if json_output {
                            let value = serde_json::to_value(&job).map_err(|error| {
                                CliError::new(format!("JSON encode failed: {error}"))
                            })?;
                            print_json(&value)?;
                        } else {
                            print_job_human(&job);
                        }
                        if !job.status.is_terminal() {
                            return Err(CliError::with_code("timed out waiting for job", 1));
                        }
                        return Ok(());
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!(
                    "Analysis batch queued: job {} task={} units={} reused={} estimated={}c",
                    result.job_id,
                    result.task_kind.as_str(),
                    result.unit_count,
                    result.reused_count,
                    result.estimated_cost_cents
                );
            }
            Ok(())
        }
        AnalysisCommands::Coverage {
            asset_ids,
            collection_id,
        } => {
            let params = AnalysisCoverageParams {
                asset_ids: if asset_ids.is_empty() {
                    None
                } else {
                    Some(asset_ids)
                },
                collection_id,
            };
            let result: AnalysisCoverageResult = client
                .analysis_coverage(&params)
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!(
                    "Active assets: {}  authoritative descriptions: {}/{}  authoritative tags: {}/{}  machine suggestions: {}/{}",
                    result.total_active,
                    result.authoritative_descriptions.covered,
                    result.authoritative_descriptions.total,
                    result.authoritative_tags.covered,
                    result.authoritative_tags.total,
                    result.machine_suggestions.assets_with_suggestions,
                    result.machine_suggestions.total
                );
                if let Some(collection_id) = &result.collection_id {
                    println!("Collection: {collection_id}");
                }
                for task in &result.tasks {
                    println!(
                        "{} covered={} partial={} waiting={} failed={} pending={} units={} (queued={} running={} succeeded={} failed={} unknown={} skipped={})",
                        task.task_kind.as_str(),
                        task.covered_assets,
                        task.partial_assets,
                        task.waiting_assets,
                        task.failed_assets,
                        task.pending_assets,
                        task.units_total,
                        task.units_queued,
                        task.units_running,
                        task.units_succeeded,
                        task.units_failed,
                        task.units_unknown,
                        task.units_skipped
                    );
                    for (reason, count) in &task.waiting {
                        println!("  waiting {reason}: {count}");
                    }
                }
                for partial in &result.visual_partial_sequences {
                    println!(
                        "visual_partial {}@{} frames {}/{}",
                        partial.asset_id,
                        partial.version_id,
                        partial.processed_frames,
                        partial.applicable_frames
                    );
                }
                for partial in &result.ocr_partial_sequences {
                    println!(
                        "ocr_partial {}@{} frames {}/{}",
                        partial.asset_id,
                        partial.version_id,
                        partial.processed_frames,
                        partial.applicable_frames
                    );
                }
                for partial in &result.semantic_partial_sequences {
                    let intervals = partial
                        .coverage_intervals
                        .iter()
                        .map(|interval| format!("{}-{}", interval.start_index, interval.end_index))
                        .collect::<Vec<_>>()
                        .join(",");
                    println!(
                        "semantic_partial {}@{} frames {}/{} segments {}/{} intervals=[{}] frames_seen={}",
                        partial.asset_id,
                        partial.version_id,
                        partial.processed_frames,
                        partial.applicable_frames,
                        partial.processed_segments,
                        partial.applicable_segments,
                        intervals,
                        partial.frames_seen.join(",")
                    );
                }
            }
            Ok(())
        }
        AnalysisCommands::Usage { day } => {
            let result: AnalysisUsageResult =
                client
                    .analysis_usage(&AnalysisUsageParams { day })
                    .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!(
                    "Day: {} ({})  budget={}c spent={}c reserved={}c remaining={}c",
                    result.day,
                    result.timezone,
                    result.daily_budget_cents,
                    result.spent_cents,
                    result.reserved_cents,
                    result.remaining_cents
                );
                for entry in &result.entries {
                    let failure = entry
                        .failure_reason
                        .as_deref()
                        .map(|reason| format!(" failure_reason={reason}"))
                        .unwrap_or_default();
                    println!(
                        "  {} {} status={} cost={}c provider={} model={}@{}{}",
                        entry.created_at,
                        entry.task_kind.as_str(),
                        entry.status,
                        entry.cost_cents,
                        entry.provider_id,
                        entry.model,
                        entry.model_version,
                        failure
                    );
                }
            }
            Ok(())
        }
    }
}

struct SearchArgs {
    query: Option<String>,
    filters: Option<String>,
    filters_file: Option<PathBuf>,
    limit: Option<u32>,
    result_level: String,
    cursor: Option<String>,
    collections: Vec<String>,
    series: Option<String>,
    missing_fields: Vec<String>,
}

fn load_search_filters(args: &SearchArgs) -> Result<Option<Value>, CliError> {
    if let Some(path) = &args.filters_file {
        let bytes = fs::read(path).map_err(|error| {
            CliError::new(format!(
                "failed to read filters {}: {error}",
                path.display()
            ))
        })?;
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|error| CliError::new(format!("filters file is not valid JSON: {error}")))?;
        if !value.is_object() {
            return Err(CliError::new("filters must be a JSON object"));
        }
        return Ok(Some(value));
    }
    if let Some(raw) = &args.filters {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(CliError::new("filters must not be empty"));
        }
        let value = if trimmed.starts_with('{') {
            serde_json::from_str::<Value>(trimmed)
                .map_err(|error| CliError::new(format!("filters are not valid JSON: {error}")))?
        } else {
            let bytes = fs::read(trimmed).map_err(|error| {
                CliError::new(format!("failed to read filters {trimmed}: {error}"))
            })?;
            serde_json::from_slice::<Value>(&bytes).map_err(|error| {
                CliError::new(format!("filters file is not valid JSON: {error}"))
            })?
        };
        if !value.is_object() {
            return Err(CliError::new("filters must be a JSON object"));
        }
        return Ok(Some(value));
    }
    Ok(None)
}

fn cmd_search(runtime_dir: &Path, json_output: bool, args: SearchArgs) -> Result<(), CliError> {
    if !matches!(args.result_level.as_str(), "asset" | "frame") {
        return Err(CliError::new("result-level must be asset or frame"));
    }
    let mut params = serde_json::Map::new();
    let mut filters = load_search_filters(&args)?;
    if !args.collections.is_empty() || args.series.is_some() || !args.missing_fields.is_empty() {
        let object = filters.get_or_insert_with(|| Value::Object(serde_json::Map::new()));
        let Some(map) = object.as_object_mut() else {
            return Err(CliError::new("filters must be a JSON object"));
        };
        if !args.collections.is_empty() {
            map.insert(
                "collection_ids".to_string(),
                Value::Array(
                    args.collections
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect(),
                ),
            );
        }
        if let Some(series) = &args.series {
            map.insert("series".to_string(), Value::String(series.clone()));
        }
        if !args.missing_fields.is_empty() {
            map.insert(
                "missing_fields".to_string(),
                Value::Array(
                    args.missing_fields
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect(),
                ),
            );
        }
    }
    if let Some(query) = args.query {
        params.insert("query".to_string(), Value::String(query));
    }
    if let Some(filters) = filters {
        params.insert("filters".to_string(), filters);
    }
    if let Some(limit) = args.limit {
        params.insert("limit".to_string(), Value::from(limit));
    }
    if let Some(cursor) = args.cursor {
        params.insert("cursor".to_string(), Value::String(cursor));
    }
    params.insert("result_level".to_string(), Value::String(args.result_level));
    let mut client = admin_client(runtime_dir)?;
    let value = client
        .call_value("assets.search", Value::Object(params), None)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    let result: shiori_api::SearchResult = serde_json::from_value(value.clone())
        .map_err(|error| CliError::new(format!("failed to decode search result: {error}")))?;
    if json_output {
        print_json(&value)?;
        return Ok(());
    }
    println!(
        "Results: {} (has_more={}, truncated={}, index_generation={})",
        result.items.len(),
        result.has_more,
        result.truncated,
        result.index_generation
    );
    let modes: Vec<String> = result
        .retrieval
        .modes_used
        .iter()
        .map(|mode| mode.as_str().to_string())
        .collect();
    println!(
        "Retrieval: modes=[{}] coverage=active:{}, lexical:{}, semantic:{}, semantic_partial:{}, features:{}, text_vectors:{}, visual_vectors:{}",
        modes.join(","),
        result.retrieval.coverage.total_active,
        result.retrieval.coverage.lexical_indexed,
        result.retrieval.coverage.semantic_indexed,
        result.retrieval.coverage.semantic_partial,
        result.retrieval.coverage.derived_features_indexed,
        result.retrieval.coverage.text_vector_indexed,
        result.retrieval.coverage.visual_vector_indexed
    );
    for note in &result.retrieval.notes {
        println!("  note: {note}");
    }
    if !result.interpretation.terms.is_empty() {
        println!("Terms: {}", result.interpretation.terms.join(", "));
    }
    if !result.interpretation.soft_intents.is_empty() {
        let intents = result
            .interpretation
            .soft_intents
            .iter()
            .map(|intent| format!("{}:{}", intent.kind, intent.value))
            .collect::<Vec<_>>()
            .join(", ");
        println!("Soft intents: {intents}");
    }
    println!(
        "Effective filters: {}",
        serde_json::to_string(&result.interpretation.effective_filters).unwrap_or_default()
    );
    for (index, card) in result.items.iter().enumerate() {
        let mut identity = format!("{} @ {}", card.asset_id, card.version_id);
        if let Some(frame_key) = &card.frame_key {
            identity.push_str(&format!(" frame={frame_key}"));
        }
        if let Some(sequence) = &card.sequence {
            identity.push_str(&format!(" sequence={sequence}"));
        }
        if let Some(time_ms) = card.time_ms {
            identity.push_str(&format!(" time_ms={time_ms}"));
        }
        println!("[{:>2}] {identity}", index + 1);
        if let Some(title) = &card.title {
            println!("     title: {title}");
        }
        if let Some(series) = &card.series {
            println!("     series: {series}");
        }
        if !card.relations.is_empty() {
            let relations = card
                .relations
                .iter()
                .map(|relation| format!("{}:{}", relation.kind.as_str(), relation.asset_id))
                .collect::<Vec<_>>()
                .join(", ");
            println!("     relations: {relations}");
        }
        if let Some(sequence) = &card.matched_sequence {
            println!("     matched_sequence: {sequence}");
        }
        if let Some(frame_key) = &card.matched_frame_key {
            println!("     matched_frame_key: {frame_key}");
        }
        if !card.reasons.is_empty() {
            let reasons = card
                .reasons
                .iter()
                .map(|reason| {
                    format!(
                        "{}:{} - {}",
                        reason.kind.as_str(),
                        reason.field,
                        reason.detail
                    )
                })
                .collect::<Vec<_>>()
                .join("; ");
            println!("     reasons: {reasons}");
        }
        if let Some(preview) = &card.preview_ref {
            println!("     preview: {}", preview.preview_id);
        }
    }
    for suggestion in &result.suggestions {
        println!("Suggestion: {suggestion}");
    }
    if let Some(cursor) = &result.next_cursor {
        println!("Next cursor: {cursor}");
    }
    Ok(())
}

fn load_json_or_file(raw: &str, label: &str) -> Result<Value, CliError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CliError::new(format!("{label} must not be empty")));
    }
    if trimmed.starts_with('[') || trimmed.starts_with('{') {
        return serde_json::from_str::<Value>(trimmed)
            .map_err(|error| CliError::new(format!("{label} is not valid JSON: {error}")));
    }
    let bytes = fs::read(trimmed)
        .map_err(|error| CliError::new(format!("failed to read {label} {trimmed}: {error}")))?;
    serde_json::from_slice::<Value>(&bytes)
        .map_err(|error| CliError::new(format!("{label} file is not valid JSON: {error}")))
}

fn load_items_value(raw: &str, label: &str, key: &str) -> Result<Vec<Value>, CliError> {
    let value = load_json_or_file(raw, label)?;
    if let Some(items) = value.as_array() {
        return Ok(items.clone());
    }
    if let Some(items) = value.get(key).and_then(Value::as_array) {
        return Ok(items.clone());
    }
    Err(CliError::new(format!(
        "{label} must be a JSON array or an object with `{key}`"
    )))
}

fn print_update_metadata_human(result: &UpdateMetadataResult) {
    println!(
        "Status: {} (dry_run={}, atomic={}, success={}, failure={})",
        result.status.as_str(),
        result.dry_run,
        result.atomic,
        result.success_count,
        result.failure_count
    );
    for (index, item) in result.items.iter().enumerate() {
        if item.ok {
            let detail = serde_json::json!({
                "status": item.status,
                "applied": item.applied,
                "changed_fields": item.changed_fields,
                "skipped_fields": item.skipped_fields,
                "metadata_revision": item.metadata_revision,
            });
            println!(
                "[{index}] {} ok {}",
                item.asset_id,
                serde_json::to_string(&detail).unwrap_or_default()
            );
        } else {
            let error = item
                .error
                .as_ref()
                .map(|error| client_error_message(ClientError::Api(error.clone())))
                .unwrap_or_else(|| "internal: error".to_string());
            println!("[{index}] {} failed {}", item.asset_id, error);
        }
    }
}

fn parse_update_mode(text: &str) -> Result<MetadataUpdateMode, CliError> {
    match text {
        "merge" => Ok(MetadataUpdateMode::Merge),
        "fill_missing" => Ok(MetadataUpdateMode::FillMissing),
        other => Err(CliError::with_code(
            format!("invalid mode `{other}` (expected merge or fill_missing)"),
            2,
        )),
    }
}

fn cmd_metadata(
    runtime_dir: &Path,
    json_output: bool,
    command: MetadataCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        MetadataCommands::Update {
            items,
            asset_id,
            expected_metadata_revision,
            expected_version,
            mode,
            patch,
            dry_run,
            atomic,
            idempotency_key,
        } => {
            let items = if let Some(raw) = items {
                let values = load_items_value(&raw, "items", "items")?;
                values
                    .into_iter()
                    .map(|value| {
                        serde_json::from_value::<UpdateMetadataItem>(value).map_err(|error| {
                            CliError::new(format!("invalid metadata update item: {error}"))
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?
            } else {
                let asset_id = asset_id
                    .ok_or_else(|| CliError::with_code("--asset-id or --items is required", 2))?;
                let expected = expected_metadata_revision.ok_or_else(|| {
                    CliError::with_code("--expected-metadata-revision is required", 2)
                })?;
                let patch_raw = patch
                    .ok_or_else(|| CliError::with_code("--patch or --items is required", 2))?;
                let patch_value: Value = serde_json::from_str(&patch_raw)
                    .map_err(|error| CliError::new(format!("patch is not valid JSON: {error}")))?;
                if !patch_value.is_object() {
                    return Err(CliError::with_code("--patch must be a JSON object", 2));
                }
                let patch: shiori_api::MetadataPatch = serde_json::from_value(patch_value)
                    .map_err(|error| CliError::new(format!("invalid metadata patch: {error}")))?;
                vec![UpdateMetadataItem {
                    asset_id,
                    expected_metadata_revision: expected,
                    expected_version,
                    mode: Some(parse_update_mode(&mode)?),
                    patch,
                }]
            };
            let params = UpdateMetadataParams {
                dry_run: Some(dry_run),
                atomic: Some(atomic),
                items,
            };
            let result = client
                .assets_update_metadata(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_update_metadata_human(&result);
            }
        }
        MetadataCommands::Revert {
            items,
            asset_id,
            expected_metadata_revision,
            to_revision,
            fields,
            dry_run,
            atomic,
            idempotency_key,
        } => {
            let items = if let Some(raw) = items {
                let values = load_items_value(&raw, "items", "items")?;
                values
                    .into_iter()
                    .map(|mut value| {
                        if let Some(object) = value.as_object_mut() {
                            if !object.contains_key("to_revision")
                                && let Some(revert_to) = object.remove("revert_to")
                            {
                                object.insert("to_revision".to_string(), revert_to);
                            }
                            object.remove("expected_version");
                        }
                        serde_json::from_value::<RevertMetadataItem>(value).map_err(|error| {
                            CliError::new(format!("invalid metadata revert item: {error}"))
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?
            } else {
                let asset_id = asset_id
                    .ok_or_else(|| CliError::with_code("--asset-id or --items is required", 2))?;
                let expected = expected_metadata_revision.ok_or_else(|| {
                    CliError::with_code("--expected-metadata-revision is required", 2)
                })?;
                let to_revision = to_revision
                    .ok_or_else(|| CliError::with_code("--to-revision is required", 2))?;
                vec![RevertMetadataItem {
                    asset_id,
                    expected_metadata_revision: expected,
                    to_revision,
                    fields: (!fields.is_empty()).then_some(fields),
                }]
            };
            let params = RevertMetadataParams {
                dry_run: Some(dry_run),
                atomic: Some(atomic),
                items,
            };
            let result = client
                .assets_revert_metadata(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_update_metadata_human(&result);
            }
        }
        MetadataCommands::Review {
            items,
            asset_id,
            expected_metadata_revision,
            fields,
            dry_run,
            atomic,
            idempotency_key,
        } => {
            let items = if let Some(raw) = items {
                let values = load_items_value(&raw, "items", "items")?;
                values
                    .into_iter()
                    .map(|value| {
                        serde_json::from_value::<ReviewMetadataItem>(value).map_err(|error| {
                            CliError::new(format!("invalid metadata review item: {error}"))
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?
            } else {
                let asset_id = asset_id
                    .ok_or_else(|| CliError::with_code("--asset-id or --items is required", 2))?;
                let expected = expected_metadata_revision.ok_or_else(|| {
                    CliError::with_code("--expected-metadata-revision is required", 2)
                })?;
                if fields.is_empty() {
                    return Err(CliError::with_code("--field is required", 2));
                }
                vec![ReviewMetadataItem {
                    asset_id,
                    expected_metadata_revision: expected,
                    fields,
                }]
            };
            let params = ReviewMetadataParams {
                dry_run: Some(dry_run),
                atomic: Some(atomic),
                items,
            };
            let result = client
                .assets_review_metadata(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!(
                    "Status: {} (dry_run={}, atomic={}, success={}, failure={})",
                    result.status.as_str(),
                    result.dry_run,
                    result.atomic,
                    result.success_count,
                    result.failure_count
                );
                for (index, item) in result.items.iter().enumerate() {
                    if item.ok {
                        let status = match item.status {
                            ReviewItemStatus::Reviewed => "reviewed",
                            ReviewItemStatus::Unchanged => "unchanged",
                            ReviewItemStatus::WouldReview => "would_review",
                            ReviewItemStatus::WouldUnchanged => "would_unchanged",
                            ReviewItemStatus::Failed => "failed",
                        };
                        println!(
                            "[{index}] {} {status} applied={} revision={} fields=[{}]",
                            item.asset_id,
                            item.applied,
                            item.metadata_revision
                                .map(|revision| revision.to_string())
                                .unwrap_or_else(|| "-".to_string()),
                            item.fields.join(",")
                        );
                    } else {
                        let error = item
                            .error
                            .as_ref()
                            .map(|error| client_error_message(ClientError::Api(error.clone())))
                            .unwrap_or_else(|| "internal: error".to_string());
                        println!("[{index}] {} failed {error}", item.asset_id);
                    }
                }
            }
        }
    }
    Ok(())
}

fn collection_op_name(kind: CollectionOperationKind) -> &'static str {
    match kind {
        CollectionOperationKind::Create => "create",
        CollectionOperationKind::Rename => "rename",
        CollectionOperationKind::Delete => "delete",
        CollectionOperationKind::AddMembers => "add_members",
        CollectionOperationKind::RemoveMembers => "remove_members",
    }
}

fn print_collections_update_human(result: &CollectionsUpdateResult) {
    println!(
        "Status: {} (dry_run={}, atomic={}, success={}, failure={})",
        result.status.as_str(),
        result.dry_run,
        result.atomic,
        result.success_count,
        result.failure_count
    );
    for operation in &result.operations {
        let op = collection_op_name(operation.op);
        if operation.ok {
            let detail = serde_json::json!({
                "op": op,
                "collection_id": operation.collection_id,
                "revision": operation.revision,
                "status": operation.status,
                "added": operation.added,
                "removed": operation.removed,
                "unchanged": operation.unchanged,
                "failed": operation.failed,
            });
            println!(
                "[{}] ok {}",
                operation.index,
                serde_json::to_string(&detail).unwrap_or_default()
            );
        } else {
            let error = operation
                .error
                .as_ref()
                .map(|error| client_error_message(ClientError::Api(error.clone())))
                .unwrap_or_else(|| "internal: error".to_string());
            println!("[{}] {op} failed {error}", operation.index);
        }
    }
}

fn cmd_collection(
    runtime_dir: &Path,
    json_output: bool,
    command: CollectionCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let (operation, idempotency_key) = match command {
        CollectionCommands::List { collection_ids } => {
            let result: CollectionsListResult = client
                .collections_list(&CollectionsListParams {
                    collection_ids: (!collection_ids.is_empty()).then_some(collection_ids),
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else if result.collections.is_empty() {
                println!("No collections");
            } else {
                for collection in &result.collections {
                    println!(
                        "{}  {}  revision={}  members={}  {}",
                        collection.collection_id,
                        collection.name,
                        collection.revision,
                        collection.member_count,
                        collection.description.as_deref().unwrap_or("-")
                    );
                }
            }
            return Ok(());
        }
        CollectionCommands::Create {
            name,
            description,
            idempotency_key,
        } => (
            CollectionOperation::Create { name, description },
            idempotency_key,
        ),
        CollectionCommands::Rename {
            collection_id,
            name,
            description,
            expected_revision,
            idempotency_key,
        } => (
            CollectionOperation::Rename {
                collection_id,
                expected_revision,
                name,
                description,
            },
            idempotency_key,
        ),
        CollectionCommands::Delete {
            collection_id,
            expected_revision,
            idempotency_key,
        } => (
            CollectionOperation::Delete {
                collection_id,
                expected_revision,
            },
            idempotency_key,
        ),
        CollectionCommands::Add {
            collection_id,
            asset_ids,
            idempotency_key,
        } => (
            CollectionOperation::AddMembers {
                collection_id,
                asset_ids,
            },
            idempotency_key,
        ),
        CollectionCommands::Remove {
            collection_id,
            asset_ids,
            idempotency_key,
        } => (
            CollectionOperation::RemoveMembers {
                collection_id,
                asset_ids,
            },
            idempotency_key,
        ),
    };
    let result = client
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![operation],
            },
            idempotency_key.as_deref(),
        )
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        print_collections_update_human(&result);
    }
    Ok(())
}

fn parse_field_policy_mode(text: &str) -> Result<FieldPolicyMode, CliError> {
    match text {
        "open" => Ok(FieldPolicyMode::Open),
        "restricted" => Ok(FieldPolicyMode::Restricted),
        other => Err(CliError::with_code(
            format!("invalid field policy mode `{other}` (expected open or restricted)"),
            2,
        )),
    }
}

fn parse_field_source_kind(text: &str) -> Result<shiori_api::FieldSourceKind, CliError> {
    match text {
        "ai" => Ok(shiori_api::FieldSourceKind::Ai),
        "human" => Ok(shiori_api::FieldSourceKind::Human),
        other => Err(CliError::with_code(
            format!("invalid allowed kind `{other}` (expected ai or human)"),
            2,
        )),
    }
}

fn field_policy_human(policy: &shiori_api::FieldPolicy) {
    let kinds = policy
        .allowed_kinds
        .iter()
        .map(|kind| {
            serde_json::to_value(kind)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(",");
    let mode = match policy.mode {
        FieldPolicyMode::Open => "open",
        FieldPolicyMode::Restricted => "restricted",
    };
    println!(
        "{} mode={} allowed_kinds=[{kinds}] updated_at={}",
        policy.field, mode, policy.updated_at
    );
}

fn cmd_field_policy(
    runtime_dir: &Path,
    json_output: bool,
    command: FieldPolicyCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        FieldPolicyCommands::Get { field } => {
            let policy = client
                .admin_field_policy_get(&GetFieldPolicyParams { field })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&policy)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                field_policy_human(&policy);
            }
        }
        FieldPolicyCommands::List => {
            let result = client
                .admin_field_policy_list()
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                for policy in &result.policies {
                    field_policy_human(policy);
                }
            }
        }
        FieldPolicyCommands::Set {
            field,
            mode,
            allowed_kinds,
            idempotency_key,
        } => {
            let mode = parse_field_policy_mode(&mode)?;
            let allowed_kinds = allowed_kinds
                .iter()
                .map(|kind| parse_field_source_kind(kind))
                .collect::<Result<Vec<_>, _>>()?;
            let policy = client
                .admin_field_policy_set(
                    &FieldPolicySetParams {
                        field,
                        mode,
                        allowed_kinds: (!allowed_kinds.is_empty()).then_some(allowed_kinds),
                    },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&policy)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                field_policy_human(&policy);
            }
        }
    }
    Ok(())
}

fn print_tag_promotion_policy(policy: &TagPromotionPolicy) {
    println!(
        "enabled={} min_confidence={} updated_at={}",
        policy.enabled, policy.min_confidence, policy.updated_at
    );
}

fn cmd_tag_promotion(
    runtime_dir: &Path,
    json_output: bool,
    command: TagPromotionCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        TagPromotionCommands::Get => {
            let policy = client
                .admin_tag_promotion_get()
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&policy)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_tag_promotion_policy(&policy);
            }
        }
        TagPromotionCommands::Set {
            enabled,
            min_confidence,
            idempotency_key,
        } => {
            let params = TagPromotionSetParams {
                enabled,
                min_confidence,
            };
            let policy = client
                .admin_tag_promotion_set(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&policy)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_tag_promotion_policy(&policy);
            }
        }
        TagPromotionCommands::List {
            batch_key,
            asset_id,
        } => {
            let result: TagPromotionListResult = client
                .admin_tag_promotion_list(&TagPromotionListParams {
                    batch_key,
                    asset_id,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else if result.promotions.is_empty() {
                println!("No tag promotions");
            } else {
                for promotion in &result.promotions {
                    println!(
                        "{} batch={} asset={} version={} revisions={}->{} tags=[{}] provider={} model={}@{} created_at={} reverted_at={}",
                        promotion.promotion_id,
                        promotion.batch_key,
                        promotion.asset_id,
                        promotion.version_id,
                        promotion.from_revision,
                        promotion.to_revision,
                        promotion.tags.join(","),
                        promotion.provider_id,
                        promotion.model,
                        promotion.model_version,
                        promotion.created_at,
                        promotion.reverted_at.as_deref().unwrap_or("-")
                    );
                }
            }
        }
        TagPromotionCommands::Revert {
            batch_key,
            dry_run,
            idempotency_key,
        } => {
            let result: TagPromotionRevertResult = client
                .admin_tag_promotion_revert(
                    &TagPromotionRevertParams {
                        batch_key,
                        dry_run: Some(dry_run),
                    },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!(
                    "Batch {}: status={} dry_run={} success={} failure={}",
                    result.batch_key,
                    result.status.as_str(),
                    result.dry_run,
                    result.success_count,
                    result.failure_count
                );
                for (index, item) in result.items.iter().enumerate() {
                    if item.ok {
                        let status = match item.status {
                            shiori_api::TagPromotionRevertItemStatus::Reverted => "reverted",
                            shiori_api::TagPromotionRevertItemStatus::Unchanged => "unchanged",
                            shiori_api::TagPromotionRevertItemStatus::WouldRevert => "would_revert",
                            shiori_api::TagPromotionRevertItemStatus::Failed => "failed",
                        };
                        println!(
                            "[{index}] {} {status} applied={} removed=[{}] revision={}",
                            item.asset_id,
                            item.applied,
                            item.removed_tags.join(","),
                            item.metadata_revision
                                .map(|revision| revision.to_string())
                                .unwrap_or_else(|| "-".to_string())
                        );
                    } else {
                        let error = item
                            .error
                            .as_ref()
                            .map(|error| client_error_message(ClientError::Api(error.clone())))
                            .unwrap_or_else(|| "internal: error".to_string());
                        println!("[{index}] {} failed {error}", item.asset_id);
                    }
                }
            }
        }
    }
    Ok(())
}

fn cmd_controlled_terms(
    runtime_dir: &Path,
    json_output: bool,
    command: ControlledTermsCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        ControlledTermsCommands::List => {
            let result = client
                .admin_controlled_terms_list()
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else if result.terms.is_empty() {
                println!("No controlled terms");
            } else {
                for term in &result.terms {
                    println!("{}  aliases=[{}]", term.canonical, term.aliases.join(","));
                }
            }
        }
        ControlledTermsCommands::Set {
            canonical,
            aliases,
            idempotency_key,
        } => {
            let result = client
                .admin_controlled_terms_set(
                    &ControlledTermSetParams { canonical, aliases },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!(
                    "{}  aliases=[{}]",
                    result.term.canonical,
                    result.term.aliases.join(",")
                );
            }
        }
    }
    Ok(())
}

fn parse_audit_outcome(text: &str) -> Result<AuditOutcome, CliError> {
    match text {
        "ok" => Ok(AuditOutcome::Ok),
        "error" => Ok(AuditOutcome::Error),
        other => Err(CliError::with_code(
            format!("invalid audit result `{other}` (expected ok or error)"),
            2,
        )),
    }
}

fn actor_kind_name(kind: shiori_api::ActorKind) -> &'static str {
    match kind {
        shiori_api::ActorKind::Ai => "ai",
        shiori_api::ActorKind::Human => "human",
        shiori_api::ActorKind::Admin => "admin",
        shiori_api::ActorKind::System => "system",
    }
}

fn cmd_audit(
    runtime_dir: &Path,
    json_output: bool,
    command: AuditCommands,
) -> Result<(), CliError> {
    let AuditCommands::Read {
        after_seq,
        limit,
        asset_id,
        session_id,
        command,
        result,
    } = command;
    let result = result.as_deref().map(parse_audit_outcome).transpose()?;
    let mut client = admin_client(runtime_dir)?;
    let output: AuditReadResult = client
        .admin_audit_read(&AuditReadParams {
            after_seq,
            limit,
            asset_id,
            session_id,
            command,
            result,
        })
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&output)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else if output.events.is_empty() {
        println!("No audit events");
    } else {
        for event in &output.events {
            let principal = event
                .principal
                .as_ref()
                .map(|principal| format!("{}:{}", actor_kind_name(principal.kind), principal.id))
                .unwrap_or_else(|| "-".to_string());
            let resource = event.resource.as_deref().unwrap_or("-");
            let detail = serde_json::to_string(&event.detail).unwrap_or_default();
            println!(
                "seq={} {} result={} command={} resource={} principal={} session={} detail={}",
                event.seq,
                event.at,
                event.result.as_str(),
                event.command,
                resource,
                principal,
                event.session_id.as_deref().unwrap_or("-"),
                detail
            );
        }
        println!("next_seq={} has_more={}", output.next_seq, output.has_more);
    }
    Ok(())
}

fn parse_job_status(text: &str) -> Result<JobStatus, CliError> {
    match text {
        "queued" => Ok(JobStatus::Queued),
        "running" => Ok(JobStatus::Running),
        "succeeded" => Ok(JobStatus::Succeeded),
        "partial" => Ok(JobStatus::Partial),
        "failed" => Ok(JobStatus::Failed),
        "cancelled" => Ok(JobStatus::Cancelled),
        other => Err(CliError::with_code(
            format!("invalid job status `{other}`"),
            2,
        )),
    }
}

fn parse_job_kind(text: &str) -> Result<JobKind, CliError> {
    match text {
        "import_commit" => Ok(JobKind::ImportCommit),
        "analysis_batch" => Ok(JobKind::AnalysisBatch),
        other => Err(CliError::with_code(
            format!("invalid job kind `{other}`"),
            2,
        )),
    }
}

fn cmd_job_list(
    runtime_dir: &Path,
    json_output: bool,
    status: Option<String>,
    kind: Option<String>,
    limit: Option<u32>,
    cursor: Option<String>,
) -> Result<(), CliError> {
    let status = status.as_deref().map(parse_job_status).transpose()?;
    let kind = kind.as_deref().map(parse_job_kind).transpose()?;
    let mut client = admin_client(runtime_dir)?;
    let result: JobsListResult = client
        .jobs_list(&JobsListParams {
            status,
            kind,
            limit,
            cursor,
        })
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else if result.jobs.is_empty() {
        println!("No jobs");
    } else {
        for job in &result.jobs {
            println!(
                "{}  {}  {}  {}/{}  owner={} library_visible={} created={}",
                job.job_id,
                job.kind.as_str(),
                job.status.as_str(),
                job.progress.completed,
                job.progress.total,
                job.owner.kind.as_str(),
                job.library_visible,
                job.created_at
            );
        }
        if let Some(cursor) = &result.next_cursor {
            println!("Next cursor: {cursor}");
        }
    }
    Ok(())
}
