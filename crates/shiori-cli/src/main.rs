use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use shiori_api::{
    AccessRuleDeleteParams, AccessRuleDeleteResult, AccessRuleGetParams, AccessRuleListParams,
    AccessRuleListResult, AccessRuleSetParams, AccessRuleSetResult, AccessRuleView,
    AddImportRootParams, AdminRightsBackfillItem, AdminRightsBackfillParams,
    AdminRightsBackfillResult, AdminRightsRevertParams, AdminRightsReviseParams, AdminServerInfo,
    AnalysisBatchByClassParams, AnalysisBatchParams, AnalysisBatchPreviewResult,
    AnalysisBatchSubmitResult, AnalysisCapabilitiesParams, AnalysisCapabilitiesResult,
    AnalysisCompareParams, AnalysisCompareSample, AnalysisCompareSelector, AnalysisCoverageParams,
    AnalysisCoverageResult, AnalysisHeadSelector, AnalysisIndexStatusParams,
    AnalysisIndexStatusResult, AnalysisPolicy, AnalysisPolicyListResult,
    AnalysisProviderDeployment, AnalysisProviderKind, AnalysisSwitchActivateParams,
    AnalysisSwitchParams, AnalysisSwitchPreviewResult, AnalysisSwitchRollbackParams,
    AnalysisSwitchRollbackResult, AnalysisSwitchSubmitResult, AnalysisSwitchTarget,
    AnalysisTrigger, AnalysisUsageParams, AnalysisUsageResult, AnalysisWindow, ApiClient,
    ApprovalDecideParams, ApprovalDecision, ApprovalExecuteParams, ApprovalGetParams,
    ApprovalListParams, ApprovalPolicy, ApprovalPolicySetParams, ApprovalRequestParams,
    ApprovalRevokeParams, ApprovalStatus, ApprovalSummary, ApprovalView, AssetClass,
    AssetGetRequest, AssetView, AssetsGetParams, AuditOutcome, AuditReadParams, AuditReadResult,
    BackupCreateParams, BackupInfo, BackupRestoreParams, BackupVerifyParams, BackupVerifyResult,
    CancelJobParams, CandidateItemView, CandidateRefInput, CandidateSetListResult,
    CandidateSetSummary, CandidateSetView, CandidateUpdateMetadataItem,
    CandidateUpdateMetadataResult, CandidateUpdateMode, CandidatesCreateParams,
    CandidatesGetParams, CandidatesListParams, CandidatesPreviewParams, CandidatesPreviewResult,
    CandidatesUpdateMetadataParams, CandidatesUpdateParams, CapabilityTier, ClientError,
    CollectionOperation, CollectionOperationKind, CollectionsListParams, CollectionsListResult,
    CollectionsUpdateParams, CollectionsUpdateResult, ConflictDecisionKind,
    ConflictDecisionListParams, ConflictDecisionListResult, ContentAuditionParams,
    ContentAuditionResult, ContentCapabilityView, ContentFormatsResult, ContentInspectParams,
    ContentInspectResult, ContentModelSummary, ContentModelTextureView, ContentParseState,
    ContentPreviewKind, ContentPreviewParams, ContentPreviewResult, ContentPreviewState,
    ContentProfileView, ContentReadParams, ContentReadUnitParams, ContentReadUnitResult,
    ContentTimedTimeline, ContentToolView, ContentUnitView, ContentUnitsPage, ContentUnitsParams,
    ControlledTermSetParams, CreateUploadSessionParams, DeliveriesGetParams, DeliveriesListParams,
    DeliveryStatus, DeliverySummary, DeliveryView, DetectFrameStructureParams,
    DetectFrameStructureResult, DiagnoseJobsParams, EventsWatchParams, EventsWatchResult,
    ExportSubmitResult, FieldPolicyMode, FieldPolicySetParams, FileSpec, FindSimilarGranularity,
    FindSimilarParams, FindSimilarReference, FindSimilarResult, FrameStructureCandidateSource,
    FrameStructureDiff, FrameStructureMergeChoice, FrameStructureMergeParams,
    FrameStructureMergeResult, FrameStructureMergeStatus, FrameStructureMode, FrameStructureSpec,
    FrameStructureSummary, GetAnalysisPolicyParams, GetFieldPolicyParams, GetJobParams,
    ImportCommitParams, ImportCommitResult, ImportManifest, ImportPlanParams, ImportPlanResult,
    ImportPreviewOptions, IndexHeadView, IssueSessionParams, JobCancelResult, JobDiagnoseResult,
    JobKind, JobResult, JobStatus, JobView, JobsListParams, JobsListResult, LifecycleBatchParams,
    LifecycleBatchResult, LifecycleItemRequest, LifecycleItemStatus, LifecycleState,
    ListUploadSessionsParams, MachineSuggestions, MediaIndexCheckpointView, MediaIndexJobResult,
    MediaIndexStatusView, MediaIndexSubmitParams, MetadataMergeChoice, MetadataMergeParams,
    MetadataMergeResult, MetadataMergeStatus, MetadataPatch, MetadataUpdateMode, ModelPreviewMeta,
    ModelPreviewSelector, MoveAssetItem, MoveAssetItemStatus, MoveAssetsParams, MoveAssetsResult,
    Placement, PlannedVersion, PreviewBackground, PreviewKind, PreviewManifest, PreviewReadParams,
    PreviewReadResult, PreviewsGetParams, PreviewsModelParams, PreviewsModelResult,
    PreviewsTimedParams, PreviewsTimedResult, PrincipalKind, PrincipalRef, PurgeBatchResult,
    PurgeItemStatus, PurgeRetentionItem, PurgeRetentionParams, Rational, RebuildIndexParams,
    RebuildIndexResult, RebuildIndexScope, RefreshSessionParams, RemoveAnalysisProviderParams,
    RemoveImportRootParams, ReplaceContentParams, ReplaceContentResult, RestoreResult,
    RestoreVersionParams, RestoreVersionResult, RestoreVersionStatus, RetentionPolicy,
    RevertMetadataItem, RevertMetadataParams, ReviewItemStatus, ReviewMetadataItem,
    ReviewMetadataParams, RevokeSessionParams, RightsField, RightsFieldUpdate, RightsGetParams,
    RightsHistoryEntry, RightsSource, RightsView, SaveAsSubmitResult, SearchFilters,
    SearchPreviewRequest, SearchServiceSetParams, SearchServiceStatus, SearchServiceSyncResult,
    SessionListParams, SessionStatus, SetAnalysisProviderParams, SetAnalysisSettingsParams,
    SetFrameStructureParams, SetFrameStructureResult, SetFrameStructureStatus,
    SetRetentionPolicyParams, SetTierParams, TagPromotionListParams, TagPromotionListResult,
    TagPromotionPolicy, TagPromotionRevertParams, TagPromotionRevertResult, TagPromotionSetParams,
    TaskKind, TimedMatch, TimedPreviewMeta, TimedToolRef, TimedTrackView, UpdateMetadataItem,
    UpdateMetadataParams, UpdateMetadataResult, UploadCancelParams, UploadPutParams,
    UploadPutResult, UploadSealParams, UploadSessionInfo, UploadSessionStatus, VersionOrigin,
    VersionView,
};
use shiori_hub::{
    Hub, HubSearchParams, LibraryFailoverParams, LibraryTransportOptions, TenantQuota,
    TransferCommitParams, TransferPlanParams, TransferPlanResult, TransferStatusView,
};

#[derive(Parser)]
#[command(name = "shiori", version, about = "Shiori local asset library CLI")]
struct Cli {
    #[arg(long, global = true, value_name = "DIR")]
    runtime_dir: Option<PathBuf>,
    #[arg(long, global = true, value_name = "DIR")]
    hub_dir: Option<PathBuf>,
    /// Tenant id used by hub commands (default: default)
    #[arg(long, global = true, value_name = "ID", default_value = "default")]
    tenant: String,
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
}

#[derive(Subcommand)]
enum RightsCommands {
    /// Read authoritative rights facts for one asset
    Get {
        #[arg(long)]
        asset_id: String,
        /// Rights field names (repeatable, comma-separated)
        #[arg(long = "fields", value_delimiter = ',')]
        fields: Vec<String>,
        /// Include the append-only revision history
        #[arg(long)]
        include_history: bool,
    },
    /// Revise rights facts with a revision precondition (admin channel)
    Revise {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        expected_revision: u64,
        /// Updates object mapping rights field names to {known, value?} as JSON or a file
        #[arg(long, value_name = "JSON_OR_FILE")]
        updates: String,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Fill unknown rights fields in a batch without overwriting known values (admin channel)
    Backfill {
        /// Items array, or object with `items`, as JSON or a file
        #[arg(long, value_name = "JSON_OR_FILE")]
        items: String,
        /// Validate without writing
        #[arg(long)]
        dry_run: bool,
        /// Roll back the whole batch if any item fails
        #[arg(long)]
        atomic: bool,
        /// Optional batch identifier (1-128 chars of A-Za-z0-9._:-)
        #[arg(long)]
        batch_id: Option<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Revert selected rights fields to an earlier revision (admin channel)
    Revert {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        expected_revision: u64,
        #[arg(long)]
        to_revision: u64,
        /// Rights field names to revert (repeatable, comma-separated; default all)
        #[arg(long = "fields", value_delimiter = ',')]
        fields: Vec<String>,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
}

#[derive(Subcommand)]
enum AccessRuleCommands {
    /// List access rules
    List {
        /// Restrict to a principal kind (ai or human)
        #[arg(long, value_name = "ai|human")]
        principal_kind: Option<String>,
        #[arg(long)]
        principal_id: Option<String>,
        /// Maximum number of rules to output
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Show one access rule
    Get {
        #[arg(long)]
        rule_id: String,
    },
    /// Create or update an access rule from a JSON object or file
    Set {
        /// Rule definition as JSON or a file
        #[arg(long, value_name = "JSON_OR_FILE")]
        rule: String,
        #[arg(long)]
        expected_revision: Option<u64>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Delete an access rule
    Delete {
        #[arg(long)]
        rule_id: String,
        #[arg(long)]
        expected_revision: Option<u64>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
}

#[derive(Subcommand)]
enum SearchServiceCommands {
    /// Show search service configuration and snapshot status
    Get,
    /// Enable or disable the independent search service and set its endpoint
    Set {
        /// Enable or disable the independent search service (true|false)
        #[arg(long, value_name = "true|false", action = clap::ArgAction::Set)]
        enabled: bool,
        /// Service endpoint (IP:PORT; literal loopback unless SHIORI_ALLOW_REMOTE_SEARCH_SERVICE=1)
        #[arg(long, value_name = "ADDR")]
        endpoint: Option<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Rebuild the derived snapshot and report its generation, document count and hash
    Sync {
        #[arg(long)]
        idempotency_key: Option<String>,
    },
}

#[derive(Subcommand)]
enum BackupCommands {
    /// Create a consistent backup directory
    Create {
        #[arg(long, alias = "dest", value_name = "DIR")]
        destination: String,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Verify a backup directory without modifying it
    Verify {
        #[arg(long, value_name = "DIR")]
        path: String,
    },
    /// Restore a backup to a new library path
    Restore {
        #[arg(long, alias = "from", value_name = "DIR")]
        backup_path: String,
        #[arg(long, alias = "to", value_name = "DIR")]
        target_path: String,
        #[arg(long, alias = "expected-sha256", value_name = "HEX")]
        expected_snapshot_sha256: Option<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
}

#[derive(Subcommand)]
enum ApprovalCommands {
    /// Request human approval for a policy-gated action
    Request {
        #[arg(long)]
        action: String,
        /// Action params as a JSON object, or a path to a JSON file
        #[arg(long, value_name = "JSON_OR_FILE")]
        params: String,
        #[arg(long)]
        target_session: Option<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// List approvals (admin channel)
    List {
        #[arg(long, value_name = "pending|approved|denied|expired|revoked|consumed")]
        status: Option<String>,
        #[arg(long)]
        action: Option<String>,
        #[arg(long)]
        session: Option<String>,
        #[arg(long)]
        limit: Option<u32>,
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Show one approval (admin channel)
    Get {
        #[arg(long)]
        approval_id: String,
    },
    /// Approve or deny a pending approval (admin channel)
    Decide {
        #[arg(long)]
        approval_id: String,
        #[arg(long, value_name = "approve|deny")]
        decision: String,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Execute an approved admin-executed action (admin channel)
    Execute {
        #[arg(long)]
        approval_id: String,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Revoke a pending or approved approval (admin channel)
    Revoke {
        #[arg(long)]
        approval_id: String,
        #[arg(long)]
        reason: Option<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Read or update approval policy (admin channel)
    Policy {
        #[command(subcommand)]
        command: ApprovalPolicyCommands,
    },
}

#[derive(Subcommand)]
enum ApprovalPolicyCommands {
    /// Show the current approval policy
    Get,
    /// Update approval policy fields
    Set {
        #[arg(long)]
        bulk_delete_threshold: Option<u32>,
        #[arg(long)]
        approval_ttl_seconds: Option<u64>,
        #[arg(long, value_name = "true|false")]
        restricted_field_approval: Option<String>,
        #[arg(long)]
        max_pending_per_session: Option<u32>,
        #[arg(long)]
        idempotency_key: Option<String>,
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
        /// Approval ID for a bound restricted-field retry
        #[arg(long)]
        approval_id: Option<String>,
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
        /// Approval ID for a bound restricted-field retry
        #[arg(long)]
        approval_id: Option<String>,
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
enum EventsCommands {
    /// Wait for events after a cursor, returning immediately when visible events exist
    Watch {
        /// Return events with seq greater than this cursor (default 0)
        #[arg(long)]
        after_seq: Option<u64>,
        /// Maximum number of events to return (1-500, default 100)
        #[arg(long)]
        limit: Option<u32>,
        /// Maximum wait in milliseconds (0-30000, default 5000; 0 returns immediately)
        #[arg(long)]
        timeout_ms: Option<u64>,
        /// Keep watching and print each page as it arrives (Ctrl-C to stop)
        #[arg(long)]
        follow: bool,
    },
}

#[derive(Subcommand)]
enum ConflictDecisionCommands {
    /// List conflict decisions, newest first (admin channel only)
    List {
        /// Restrict to one asset ID
        #[arg(long)]
        asset_id: Option<String>,
        /// Restrict to one kind: metadata or frame_structure
        #[arg(long, value_name = "metadata|frame_structure")]
        kind: Option<String>,
        /// Maximum decisions to return (1-200, default 50)
        #[arg(long)]
        limit: Option<u32>,
        /// Opaque cursor from the previous page (last decision_id)
        #[arg(long)]
        cursor: Option<String>,
    },
}

#[derive(Subcommand)]
enum HubCommands {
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
enum HubTenantCommands {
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
enum HubLibraryCommands {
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
enum HubAssetCommands {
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
enum HubPreviewCommands {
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
enum HubContentCommands {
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
enum HubTransferCommands {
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

#[derive(Subcommand)]
enum CoreCommands {
    /// Start a Core daemon for a library
    ///
    /// Optional TCP listeners accept literal loopback addresses by default; set
    /// SHIORI_ALLOW_REMOTE_BIND=1 only when a TLS proxy or SSH tunnel protects
    /// the listener (Core does not terminate TLS itself).
    Start {
        #[arg(long, value_name = "DIR")]
        library: PathBuf,
        /// Run in the foreground instead of detaching
        #[arg(long)]
        foreground: bool,
        /// Optional data-channel TCP listener (IP:PORT; loopback unless SHIORI_ALLOW_REMOTE_BIND=1)
        #[arg(long, value_name = "ADDR")]
        data_listen: Option<String>,
        /// Optional admin-channel TCP listener (IP:PORT; loopback unless SHIORI_ALLOW_REMOTE_BIND=1)
        #[arg(long, value_name = "ADDR")]
        admin_listen: Option<String>,
    },
    /// Show Core server status
    Status,
    /// Ask the running Core daemon to shut down
    Stop,
    /// Restart the running Core daemon (preserves TCP listeners and forwards
    /// SHIORI_ALLOW_REMOTE_BIND=1 when a saved listener is non-loopback)
    Restart {
        #[arg(long, value_name = "DIR")]
        library: Option<PathBuf>,
        #[arg(long)]
        timeout_seconds: Option<u64>,
    },
    /// Stop the running Core and start a new Core binary (including schema
    /// migration backup and forward migration; preserves TCP listeners and
    /// forwards SHIORI_ALLOW_REMOTE_BIND=1 when a saved listener is non-loopback)
    Upgrade {
        #[arg(long, value_name = "DIR")]
        library: Option<PathBuf>,
        #[arg(long, value_name = "PATH")]
        core_bin: Option<PathBuf>,
        #[arg(long)]
        timeout_seconds: Option<u64>,
    },
}

#[derive(Subcommand)]
enum SessionCommands {
    /// Issue a new session token (shown once; --ttl-seconds 0 means unlimited)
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
    /// Refresh a session expiry (--ttl-seconds 0 means unlimited)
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
enum ExportCommands {
    /// Submit an asynchronous controlled export
    Create {
        #[arg(long, value_name = "JSON_OR_FILE")]
        items: String,
        #[arg(long, value_name = "DIR")]
        target_dir: String,
        #[arg(long)]
        relative_dir: Option<String>,
        /// ExportSpec JSON or file (frames, source_files or timed_frames with timed sampling spec)
        #[arg(long, value_name = "JSON_OR_FILE")]
        spec: Option<String>,
        #[arg(long)]
        wait: bool,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// List visible deliveries
    List {
        #[arg(long, value_name = "queued|running|delivered|failed")]
        status: Option<String>,
        #[arg(long)]
        limit: Option<u32>,
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Show one delivery record and optionally its manifest JSON
    Get {
        #[arg(long)]
        delivery_id: String,
        #[arg(long)]
        include_manifest: bool,
    },
}

#[derive(Subcommand)]
enum ImportCommands {
    /// Validate a manifest (PNG frame packages or non-PNG file packages), render draft previews and create an import draft
    Plan {
        #[arg(
            long,
            conflicts_with = "upload_id",
            required_unless_present = "upload_id"
        )]
        root_id: Option<String>,
        #[arg(long, conflicts_with = "root_id", required_unless_present = "root_id")]
        upload_id: Option<String>,
        #[arg(long, value_name = "FILE")]
        manifest: PathBuf,
        #[arg(long, value_name = "checkerboard|light|dark")]
        preview_background: Option<String>,
        #[arg(long)]
        preview_columns: Option<u32>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Commit a planned import draft as an asynchronous job
    Commit {
        #[arg(long)]
        draft_id: String,
        /// Wait for the import job to reach a terminal state
        #[arg(long)]
        wait: bool,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
}

#[derive(Subcommand)]
enum UploadCommands {
    /// Open a controlled upload session, optionally bound to an active data session
    Create {
        #[arg(long)]
        session_id: Option<String>,
        #[arg(long, value_name = "PATH")]
        target_placement: Option<String>,
        #[arg(long)]
        ttl_seconds: Option<u64>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// List upload sessions
    List {
        #[arg(long)]
        session_id: Option<String>,
        #[arg(long, value_name = "open|sealed|consumed|cancelled")]
        status: Option<String>,
    },
    /// Upload a local file into an open upload session
    Put {
        #[arg(long)]
        upload_id: String,
        #[arg(long, value_name = "RELATIVE")]
        path: String,
        #[arg(long, value_name = "FILE")]
        file: PathBuf,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Seal an upload session and hash its files
    Seal {
        #[arg(long)]
        upload_id: String,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Cancel an upload session and remove staged files
    Cancel {
        #[arg(long)]
        upload_id: String,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
}

#[derive(Subcommand)]
enum AssetCommands {
    /// Show one asset with its current or selected version
    Get {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        version_id: Option<String>,
        #[arg(long)]
        include_suggestions: bool,
    },
    /// Detect frame structure candidates for a source image
    Detect {
        #[arg(
            long,
            conflicts_with = "upload_id",
            required_unless_present = "upload_id"
        )]
        root_id: Option<String>,
        #[arg(long, conflicts_with = "root_id", required_unless_present = "root_id")]
        upload_id: Option<String>,
        #[arg(long)]
        source: String,
    },
    /// Replace an asset's content and create a new version
    ReplaceContent {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        expected_version: String,
        #[arg(
            long,
            conflicts_with = "upload_id",
            required_unless_present = "upload_id"
        )]
        root_id: Option<String>,
        #[arg(long, conflicts_with = "root_id", required_unless_present = "root_id")]
        upload_id: Option<String>,
        #[arg(long)]
        source: String,
        #[arg(long, value_name = "JSON_OR_FILE")]
        files: Option<String>,
        #[arg(long, value_name = "JSON_OR_FILE")]
        frame_structure: Option<String>,
        #[arg(long)]
        reuse_frame_structure: bool,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Replace an asset version's frame structure
    SetFrameStructure {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        expected_version: String,
        #[arg(long, value_name = "JSON_OR_FILE")]
        frame_structure: String,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Restore an historical version as a new current version
    RestoreVersion {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        expected_version: String,
        #[arg(long)]
        version_id: String,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Move assets to new placements
    Move {
        #[arg(long, value_name = "JSON_OR_FILE")]
        items: Option<String>,
        #[arg(long)]
        asset_id: Option<String>,
        #[arg(long, value_name = "PATH")]
        placement: Option<String>,
        #[arg(long)]
        expected_version: Option<String>,
        #[arg(long, value_name = "PATH")]
        expected_placement: Option<String>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Move assets to the trash
    #[command(alias = "delete")]
    Trash {
        #[arg(long, value_name = "JSON_OR_FILE")]
        items: Option<String>,
        #[arg(long)]
        asset_id: Option<String>,
        #[arg(long)]
        expected_version: Option<String>,
        #[arg(long)]
        approval_id: Option<String>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Restore assets from the trash
    Restore {
        #[arg(long, value_name = "JSON_OR_FILE")]
        items: Option<String>,
        #[arg(long)]
        asset_id: Option<String>,
        #[arg(long)]
        expected_version: Option<String>,
        #[arg(long, value_name = "PATH")]
        placement: Option<String>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Save selected frames, slots or a timed sampling scope as a new asset
    SaveAs {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        version_id: Option<String>,
        #[arg(long, value_name = "JSON_OR_FILE")]
        selection: Option<String>,
        #[arg(long, value_name = "PATH")]
        placement: Option<String>,
        #[arg(long, value_name = "JSON_OR_FILE")]
        metadata: Option<String>,
        #[arg(long)]
        delivery_id: Option<String>,
        #[arg(long)]
        delivery_item_index: Option<u32>,
        #[arg(long)]
        wait: bool,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Three-way merge metadata on top of a base revision
    ///
    /// Exits 0 with status=needs_resolution when conflicts remain unresolved;
    /// inspect `conflicts` in JSON output or the printed conflict lines.
    MergeMetadata {
        #[arg(long)]
        asset_id: String,
        /// Baseline metadata revision the caller edited from (1..=current)
        #[arg(long)]
        base_revision: u64,
        /// Current metadata revision the caller last read
        #[arg(long)]
        expected_revision: u64,
        /// Metadata patch as a JSON object, or a path to a JSON file
        #[arg(long, value_name = "JSON_OR_FILE")]
        patch: String,
        /// Conflict choices as a JSON array, or a path to a JSON file
        #[arg(long, value_name = "JSON_OR_FILE")]
        choices: Option<String>,
        /// Validate without writing
        #[arg(long)]
        dry_run: bool,
        /// Bound approval id for restricted fields
        #[arg(long)]
        approval_id: Option<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Merge playback/frame structure from a historical baseline into a new version
    MergeFrameStructure {
        #[arg(long)]
        asset_id: String,
        /// Historical version ID the caller edited from
        #[arg(long)]
        base_version_id: String,
        /// Current version ID the caller last read
        #[arg(long)]
        expected_version_id: String,
        /// Frame structure JSON, or a path to a JSON file
        #[arg(long, value_name = "JSON_OR_FILE")]
        frame_structure: String,
        /// Optional decision records as a JSON array, or a path to a JSON file
        #[arg(long, value_name = "JSON_OR_FILE")]
        choices: Option<String>,
        /// Validate without writing
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
}

#[derive(Subcommand)]
enum RetentionCommands {
    /// Show the current trash retention policy
    Get,
    /// Set the trash retention period in seconds
    Set {
        #[arg(long)]
        trash_retention_seconds: u64,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Purge assets immediately, bypassing trash retention
    Purge {
        #[arg(long, value_name = "JSON_OR_FILE")]
        items: Option<String>,
        #[arg(long)]
        asset_id: Option<String>,
        #[arg(long)]
        expected_version: Option<String>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
}

#[derive(Subcommand)]
enum CandidateCommands {
    /// Create a candidate set from ordered asset references
    Create {
        #[arg(long, value_name = "JSON_OR_FILE")]
        items: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        ttl_seconds: Option<u64>,
        #[arg(long)]
        capacity: Option<u32>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Show one candidate set with per-item resolution states
    Get {
        #[arg(long)]
        candidate_set_id: String,
    },
    /// Replace or append candidate references with an expected revision
    Update {
        #[arg(long)]
        candidate_set_id: String,
        #[arg(long)]
        expected_revision: u64,
        #[arg(long, value_name = "JSON_OR_FILE")]
        items: String,
        #[arg(long, default_value = "replace", value_name = "replace|append")]
        mode: String,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Delete a candidate set
    Delete {
        #[arg(long)]
        candidate_set_id: String,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// List candidate sets owned by the current channel
    List {
        #[arg(long)]
        limit: Option<u32>,
    },
    /// Preview a candidate item using its captured version
    Preview {
        #[arg(long)]
        candidate_set_id: String,
        #[arg(long)]
        index: u32,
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
    /// Write metadata back through captured candidate references
    WriteMetadata {
        #[arg(long)]
        candidate_set_id: String,
        #[arg(long, value_name = "JSON_OR_FILE")]
        items: String,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        atomic: bool,
        #[arg(long)]
        approval_id: Option<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
}

#[derive(Subcommand)]
enum JobCommands {
    /// Show a background job's status, progress and result
    Get {
        #[arg(long)]
        job_id: String,
    },
    /// Cancel a queued or running job (or inspect terminal cancel outcome)
    Cancel {
        #[arg(long)]
        job_id: String,
        #[arg(long)]
        reason: Option<String>,
    },
    /// List visible background jobs
    List {
        #[arg(long, value_name = "queued|running|succeeded|partial|failed|cancelled")]
        status: Option<String>,
        #[arg(
            long,
            value_name = "import_commit|analysis_batch|export_assets|save_as|media_index"
        )]
        kind: Option<String>,
        #[arg(long)]
        limit: Option<u32>,
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Diagnose queues, outbox, reconciliation and stuck jobs (admin channel)
    Diagnose {
        #[arg(long)]
        job_id: Option<String>,
        #[arg(long)]
        stale_after_seconds: Option<u64>,
        #[arg(long)]
        limit: Option<u32>,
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
            value_name = "semantic_analysis|text_embedding|visual_embedding|ocr|transcription"
        )]
        task_kind: String,
        #[arg(long = "asset-id", value_delimiter = ',')]
        asset_ids: Vec<String>,
        #[arg(long, value_parser = parse_batch_class, conflicts_with = "asset_ids", value_name = "static_image|frame_sequence|document|timed_media|model|bundle|opaque")]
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
            value_name = "semantic_analysis|text_embedding|visual_embedding|ocr|transcription"
        )]
        task_kind: String,
        #[arg(long = "asset-id", value_delimiter = ',')]
        asset_ids: Vec<String>,
        #[arg(long, value_parser = parse_batch_class, conflicts_with = "asset_ids", value_name = "static_image|frame_sequence|document|timed_media|model|bundle|opaque")]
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
    /// Show provider locality, active index heads and coverage summary
    Capabilities,
    /// Preview, submit, activate or roll back model index switches
    Switch {
        #[command(subcommand)]
        command: AnalysisSwitchCommands,
    },
    /// Inspect index heads, spaces and usage or compare frozen samples
    Index {
        #[command(subcommand)]
        command: AnalysisIndexCommands,
    },
}

#[derive(Subcommand)]
enum AnalysisSwitchCommands {
    /// Preview a switch build without writing or calling providers
    Preview {
        /// JSON array or file with [{task_kind, provider_id}]
        #[arg(long, value_name = "JSON_OR_FILE")]
        targets: String,
        #[arg(long = "asset-id", value_delimiter = ',')]
        asset_ids: Vec<String>,
        #[arg(long, value_parser = parse_batch_class, conflicts_with = "asset_ids", value_name = "static_image|frame_sequence|document|timed_media|model|bundle|opaque")]
        asset_class: Option<AssetClass>,
        #[arg(long = "collection-id", alias = "collection", conflicts_with_all = ["asset_ids", "asset_class"])]
        collection_id: Option<String>,
        #[arg(long)]
        retry_failed: bool,
    },
    /// Submit fixed-provider switch build jobs
    Submit {
        /// JSON array or file with [{task_kind, provider_id}]
        #[arg(long, value_name = "JSON_OR_FILE")]
        targets: String,
        #[arg(long = "asset-id", value_delimiter = ',')]
        asset_ids: Vec<String>,
        #[arg(long, value_parser = parse_batch_class, conflicts_with = "asset_ids", value_name = "static_image|frame_sequence|document|timed_media|model|bundle|opaque")]
        asset_class: Option<AssetClass>,
        #[arg(long = "collection-id", alias = "collection", conflicts_with_all = ["asset_ids", "asset_class"])]
        collection_id: Option<String>,
        #[arg(long)]
        retry_failed: bool,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Activate a built provider space for the query index head
    Activate {
        #[arg(
            long,
            value_name = "semantic_analysis|text_embedding|visual_embedding|ocr|transcription"
        )]
        task_kind: String,
        #[arg(long)]
        provider_id: String,
        #[arg(long)]
        expected_generation: Option<u32>,
        #[arg(long)]
        allow_partial: bool,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Roll back the active index head to the previous generation or policy
    Rollback {
        #[arg(
            long,
            value_name = "semantic_analysis|text_embedding|visual_embedding|ocr|transcription"
        )]
        task_kind: String,
        #[arg(long)]
        expected_generation: Option<u32>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
}

#[derive(Subcommand)]
enum AnalysisIndexCommands {
    /// Show index heads, provider spaces, coverage, usage and today's spend
    Status {
        #[arg(
            long,
            value_name = "semantic_analysis|text_embedding|visual_embedding|ocr|transcription"
        )]
        task_kind: Option<String>,
    },
    /// Compare frozen samples across two provider spaces without switching heads
    Compare {
        #[arg(long, value_name = "text_embedding|visual_embedding")]
        task_kind: String,
        /// Two comma-separated provider IDs (from,to); alternative to --from/--to
        #[arg(long = "provider-ids", value_delimiter = ',', value_name = "ID,ID")]
        provider_ids: Vec<String>,
        /// Selector: provider:<id>, generation:<N>, head:active|previous, or JSON/file
        #[arg(long, value_name = "SELECTOR")]
        from: Option<String>,
        /// Selector: provider:<id>, generation:<N>, head:active|previous, or JSON/file
        #[arg(long, value_name = "SELECTOR")]
        to: Option<String>,
        /// JSON array or file with [{query, expected_asset_ids?, filters?, ...}]
        #[arg(long, value_name = "JSON_OR_FILE")]
        samples: String,
        #[arg(long, value_name = "1..50")]
        limit: Option<u32>,
    },
}

#[derive(clap::Args)]
struct AnalysisProviderSetArgs {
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
    /// Where the provider runs: external (default), local, or hybrid
    #[arg(long, default_value = "external", value_name = "external|local|hybrid")]
    deployment: String,
    /// Tasks executed locally for hybrid providers (repeatable/comma-separated)
    #[arg(
        long = "local-capability",
        value_delimiter = ',',
        value_name = "semantic_analysis|text_embedding|visual_embedding|ocr|transcription"
    )]
    local_capabilities: Vec<String>,
    /// Text and visual embeddings of this provider share one vector space
    #[arg(long)]
    shared_image_text_space: bool,
}

#[derive(Subcommand)]
enum AnalysisProviderCommands {
    /// Add or update a provider (API key comes from an environment variable name)
    Set(Box<AnalysisProviderSetArgs>),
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
            value_name = "semantic_analysis|text_embedding|visual_embedding|ocr|transcription"
        )]
        task_kind: String,
    },
    /// List all task policies
    List,
    /// Update one task policy
    Set {
        #[arg(
            long,
            value_name = "semantic_analysis|text_embedding|visual_embedding|ocr|transcription"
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
    /// Clear derived state and schedule index/derived rebuilds
    RebuildIndex {
        #[arg(long, value_name = "all|search")]
        scope: Option<String>,
        #[arg(long)]
        wait: bool,
        #[arg(long)]
        timeout_seconds: Option<u64>,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
}

#[derive(Subcommand)]
enum MediaCommands {
    /// Work with timed-media derived index jobs
    Index {
        #[command(subcommand)]
        command: MediaIndexCommands,
    },
}

#[derive(Subcommand)]
enum MediaIndexCommands {
    /// Submit or reuse a media index job for a timed-media version
    Submit {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        version_id: Option<String>,
        /// Force a rebuild even when a done state exists for the same source
        #[arg(long)]
        force: bool,
        /// Wait for the media index job to reach a terminal state
        #[arg(long)]
        wait: bool,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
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
    /// Render a numbered filmstrip or contact sheet from a timed-media sampling plan
    Timed {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        version_id: Option<String>,
        #[arg(long)]
        track_id: Option<String>,
        #[arg(long)]
        start_ms: u64,
        #[arg(long)]
        end_ms: u64,
        /// Sample rate numerator (Hz)
        #[arg(long)]
        sample_rate_num: u64,
        /// Sample rate denominator (Hz)
        #[arg(long)]
        sample_rate_den: u64,
        /// Optional playback FPS hint numerator (accepted for symmetry with timed sampling specs)
        #[arg(long)]
        playback_fps_num: Option<u64>,
        /// Optional playback FPS hint denominator
        #[arg(long)]
        playback_fps_den: Option<u64>,
        #[arg(
            long,
            default_value = "filmstrip",
            value_name = "filmstrip|contact_sheet"
        )]
        kind: String,
        #[arg(long)]
        columns: Option<u32>,
        #[arg(long, value_name = "checkerboard|light|dark")]
        background: Option<String>,
        /// Request inline preview bytes in JSON output
        #[arg(long)]
        inline: bool,
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Render a numbered model preview for a version
    Model {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        version_id: Option<String>,
        /// 3D orthographic view (repeatable or comma-separated)
        #[arg(
            long = "view",
            value_delimiter = ',',
            value_name = "front|right|back|top"
        )]
        views: Vec<String>,
        #[arg(long, value_name = "NAME")]
        skin: Option<String>,
        #[arg(long, value_name = "NAME")]
        animation: Option<String>,
        #[arg(long, value_name = "NAME")]
        expression: Option<String>,
        /// Spine animation sample time in milliseconds
        #[arg(long = "time-ms", alias = "sample-ms")]
        time_ms: Option<u64>,
        #[arg(long, value_name = "checkerboard|light|dark")]
        background: Option<String>,
        #[arg(long)]
        width: Option<u32>,
        #[arg(long)]
        height: Option<u32>,
        #[arg(long)]
        columns: Option<u32>,
        /// Request inline preview bytes in JSON output
        #[arg(long)]
        inline: bool,
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum ContentCommands {
    /// List supported content formats, asset classes and external tool availability
    Formats,
    /// Inspect one asset's content format profile, capability and optional units
    Inspect {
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
    /// List paginated content units with stable locators
    Units {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        version_id: Option<String>,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        limit: Option<u32>,
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Read a character range of one content unit
    ReadUnit {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        version_id: Option<String>,
        #[arg(long)]
        unit_id: String,
        #[arg(long)]
        offset: Option<u32>,
        #[arg(long)]
        max_chars: Option<u32>,
    },
    /// Render a controlled content preview (document text, table, subtitles, timeline, archive entries or model summary)
    Preview {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        version_id: Option<String>,
        #[arg(long)]
        unit_id: Option<String>,
        #[arg(long)]
        page: Option<u32>,
        #[arg(long)]
        time_ms: Option<u64>,
        #[arg(long)]
        max_chars: Option<u32>,
        #[arg(long)]
        limit: Option<u32>,
        /// Preview kind (e.g. model)
        #[arg(long)]
        kind: Option<String>,
        /// Model preview selector as a JSON object, or a path to a JSON file
        #[arg(long, value_name = "JSON_OR_FILE")]
        selector: Option<String>,
        #[arg(long, value_name = "NAME")]
        skin: Option<String>,
        #[arg(long, value_name = "NAME")]
        animation: Option<String>,
        #[arg(long, value_name = "NAME")]
        expression: Option<String>,
        /// 3D orthographic view (repeatable or comma-separated)
        #[arg(
            long = "view",
            value_delimiter = ',',
            value_name = "front|right|back|top"
        )]
        views: Vec<String>,
        #[arg(long, value_name = "checkerboard|light|dark")]
        background: Option<String>,
        #[arg(long)]
        width: Option<u32>,
        #[arg(long)]
        height: Option<u32>,
        #[arg(long)]
        columns: Option<u32>,
    },
    /// Extract a cached WAV audition clip from a timed-media asset's audio track
    Audition {
        #[arg(long)]
        asset_id: String,
        #[arg(long)]
        version_id: Option<String>,
        #[arg(long)]
        track_id: Option<String>,
        #[arg(long)]
        start_ms: u64,
        #[arg(long)]
        end_ms: Option<u64>,
        #[arg(long)]
        duration_ms: Option<u64>,
        #[arg(long, value_name = "8000..48000")]
        sample_rate_hz: Option<u32>,
        #[arg(long, value_name = "1|2")]
        channels: Option<u8>,
        /// Request inline base64 audio bytes in JSON output
        #[arg(long)]
        inline: bool,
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
    // Clap's command tree and large command handlers exceed the 1 MiB Windows
    // main-thread stack in debug builds; run CLI work on a dedicated stack.
    let entry = || -> ExitCode {
        let cli = match Cli::try_parse() {
            Ok(cli) => cli,
            Err(error) => {
                let _ = error.print();
                return ExitCode::from(if error.use_stderr() { 2 } else { 0 });
            }
        };
        let runtime_dir = resolve_runtime_dir(&cli.runtime_dir);
        let hub_dir = resolve_hub_dir(&cli.hub_dir);
        match run(cli, runtime_dir, hub_dir) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("shiori: {}", error.message);
                ExitCode::from(error.exit_code)
            }
        }
    };
    match std::thread::Builder::new()
        .name("shiori-cli".to_string())
        .stack_size(16 * 1024 * 1024)
        .spawn(entry)
    {
        Ok(handle) => handle
            .join()
            .unwrap_or_else(|payload| std::panic::resume_unwind(payload)),
        Err(error) => {
            eprintln!("shiori: failed to start CLI thread: {error}");
            ExitCode::from(1)
        }
    }
}

fn run(cli: Cli, runtime_dir: PathBuf, hub_dir: PathBuf) -> Result<(), CliError> {
    let tenant = cli.tenant.clone();
    match cli.command {
        Commands::Hub { command } => cmd_hub(&hub_dir, cli.json, &tenant, command),
        Commands::Core { command } => match command {
            CoreCommands::Start {
                library,
                foreground,
                data_listen,
                admin_listen,
            } => cmd_core_start(
                &runtime_dir,
                cli.json,
                &library,
                foreground,
                data_listen.as_deref(),
                admin_listen.as_deref(),
            ),
            CoreCommands::Status => cmd_core_status(&runtime_dir, cli.json),
            CoreCommands::Stop => cmd_core_stop(&runtime_dir, cli.json),
            CoreCommands::Restart {
                library,
                timeout_seconds,
            } => cmd_core_restart(&runtime_dir, cli.json, library, timeout_seconds),
            CoreCommands::Upgrade {
                library,
                core_bin,
                timeout_seconds,
            } => cmd_core_upgrade(&runtime_dir, cli.json, library, core_bin, timeout_seconds),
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
            ImportCommands::Plan {
                root_id,
                upload_id,
                manifest,
                preview_background,
                preview_columns,
                idempotency_key,
            } => cmd_import_plan(
                &runtime_dir,
                cli.json,
                ImportPlanArgs {
                    root_id,
                    upload_id,
                    manifest,
                    preview_background,
                    preview_columns,
                    idempotency_key,
                },
            ),
            ImportCommands::Commit {
                draft_id,
                wait,
                idempotency_key,
            } => cmd_import_commit(&runtime_dir, cli.json, draft_id, wait, idempotency_key),
        },
        Commands::Upload { command } => cmd_upload(&runtime_dir, cli.json, command),
        Commands::Asset { command } => cmd_asset(&runtime_dir, cli.json, command),
        Commands::Retention { command } => cmd_retention(&runtime_dir, cli.json, command),
        Commands::Capabilities => cmd_capabilities(&runtime_dir, cli.json),
        Commands::Candidate { command } => cmd_candidate(&runtime_dir, cli.json, command),
        Commands::FindSimilar {
            reference,
            granularity,
            limit,
            filters,
            preview_kind,
            preview_background,
            preview_columns,
            preview_inline,
            include_same_asset,
            include_identical_sources,
            cursor,
        } => cmd_find_similar(
            &runtime_dir,
            cli.json,
            FindSimilarArgs {
                reference,
                granularity,
                limit,
                filters,
                preview_kind,
                preview_background,
                preview_columns,
                preview_inline,
                include_same_asset,
                include_identical_sources,
                cursor,
            },
        ),
        Commands::Job { command } => match command {
            JobCommands::Get { job_id } => cmd_job_get(&runtime_dir, cli.json, job_id),
            JobCommands::Cancel { job_id, reason } => {
                cmd_job_cancel(&runtime_dir, cli.json, job_id, reason)
            }
            JobCommands::List {
                status,
                kind,
                limit,
                cursor,
            } => cmd_job_list(&runtime_dir, cli.json, status, kind, limit, cursor),
            JobCommands::Diagnose {
                job_id,
                stale_after_seconds,
                limit,
            } => cmd_job_diagnose(&runtime_dir, cli.json, job_id, stale_after_seconds, limit),
        },
        Commands::Analysis { command } => cmd_analysis(&runtime_dir, cli.json, command),
        Commands::Maintenance { command } => cmd_maintenance(&runtime_dir, cli.json, command),
        Commands::Media { command } => cmd_media(&runtime_dir, cli.json, command),
        Commands::Metadata { command } => cmd_metadata(&runtime_dir, cli.json, command),
        Commands::Collection { command } => cmd_collection(&runtime_dir, cli.json, command),
        Commands::FieldPolicy { command } => cmd_field_policy(&runtime_dir, cli.json, command),
        Commands::TagPromotion { command } => cmd_tag_promotion(&runtime_dir, cli.json, command),
        Commands::ControlledTerms { command } => {
            cmd_controlled_terms(&runtime_dir, cli.json, command)
        }
        Commands::Audit { command } => cmd_audit(&runtime_dir, cli.json, command),
        Commands::Events { command } => cmd_events(&runtime_dir, cli.json, command),
        Commands::ConflictDecisions { command } => {
            cmd_conflict_decisions(&runtime_dir, cli.json, command)
        }
        Commands::Export { command } => cmd_export(&runtime_dir, cli.json, command),
        Commands::Approval { command } => cmd_approval(&runtime_dir, cli.json, command),
        Commands::Backup { command } => cmd_backup(&runtime_dir, cli.json, command),
        Commands::Rights { command } => cmd_rights(&runtime_dir, cli.json, command),
        Commands::AccessRule { command } => cmd_access_rule(&runtime_dir, cli.json, command),
        Commands::SearchService { command } => cmd_search_service(&runtime_dir, cli.json, command),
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
            PreviewCommands::Timed {
                asset_id,
                version_id,
                track_id,
                start_ms,
                end_ms,
                sample_rate_num,
                sample_rate_den,
                playback_fps_num,
                playback_fps_den,
                kind,
                columns,
                background,
                inline,
                output,
            } => cmd_preview_timed(
                &runtime_dir,
                cli.json,
                PreviewTimedArgs {
                    asset_id,
                    version_id,
                    track_id,
                    start_ms,
                    end_ms,
                    sample_rate_num,
                    sample_rate_den,
                    playback_fps_num,
                    playback_fps_den,
                    kind,
                    columns,
                    background,
                    inline,
                    output,
                },
            ),
            PreviewCommands::Model {
                asset_id,
                version_id,
                views,
                skin,
                animation,
                expression,
                time_ms,
                background,
                width,
                height,
                columns,
                inline,
                output,
            } => cmd_preview_model(
                &runtime_dir,
                cli.json,
                PreviewModelArgs {
                    asset_id,
                    version_id,
                    views,
                    skin,
                    animation,
                    expression,
                    sample_ms: time_ms,
                    background,
                    width,
                    height,
                    columns,
                    inline,
                    output,
                },
            ),
        },
        Commands::Content { command } => cmd_content(&runtime_dir, cli.json, command),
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

fn resolve_hub_dir(explicit: &Option<PathBuf>) -> PathBuf {
    if let Some(dir) = explicit {
        return std::path::absolute(dir).unwrap_or_else(|_| dir.clone());
    }
    if let Some(dir) = std::env::var_os("SHIORI_HUB_DIR")
        && !dir.is_empty()
    {
        let path = PathBuf::from(dir);
        return std::path::absolute(&path).unwrap_or(path);
    }
    shiori_hub::state::default_hub_dir()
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
        // Prefer the user's login runtime dir when the environment omits
        // XDG_RUNTIME_DIR, so the desktop, CLI and MCP still share one Core.
        let run_user = PathBuf::from(format!("/run/user/{uid}"));
        if run_user.is_dir() {
            return run_user.join("shiori");
        }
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
            let mut message =
                if let Some(reason) = api.details.get("reason").and_then(Value::as_str) {
                    format!("{}: {} ({reason})", api.code, api.message)
                } else {
                    format!("{}: {}", api.code, api.message)
                };
            // Output-root and approval details are surfaced verbatim so scripts
            // can forward approval identifiers without parsing Core JSON.
            for key in [
                "available_root_ids",
                "approval_required",
                "approval_action",
                "approval_id",
                "expires_at",
                "approval_unavailable",
                "max_pending",
                "policy",
                "threshold",
                "planned_changes",
                "preview_digest",
                "issue_codes",
                "actual",
                "issue",
            ] {
                if let Some(value) = api.details.get(key) {
                    let rendered = match value {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    };
                    message.push_str(&format!(" {key}={rendered}"));
                }
            }
            message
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
    data_listen: Option<&str>,
    admin_listen: Option<&str>,
) -> Result<(), CliError> {
    let library = std::path::absolute(library).unwrap_or_else(|_| library.to_path_buf());
    let runtime = std::path::absolute(runtime_dir).unwrap_or_else(|_| runtime_dir.to_path_buf());
    let binary = core_binary()?;

    if foreground {
        let mut command = Command::new(&binary);
        command
            .arg("--library")
            .arg(&library)
            .arg("--runtime-dir")
            .arg(&runtime);
        if let Some(addr) = data_listen {
            command.arg("--data-listen").arg(addr);
        }
        if let Some(addr) = admin_listen {
            command.arg("--admin-listen").arg(addr);
        }
        let status = command.status().map_err(|error| {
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

    let log_path = runtime.join("core.log");
    let mut child = spawn_detached_core(
        &binary,
        &library,
        &runtime,
        &log_path,
        data_listen,
        admin_listen,
        false,
    )?;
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
                if let Some(addr) = &info.data_listen {
                    println!("Data listen: {addr}");
                }
                if let Some(addr) = &info.admin_listen {
                    println!("Admin listen: {addr}");
                }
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
                if let Some(addr) = &info.data_listen {
                    println!("Data listen: {addr}");
                }
                if let Some(addr) = &info.admin_listen {
                    println!("Admin listen: {addr}");
                }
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

fn endpoint_present(runtime_dir: &Path, channel: &str) -> bool {
    #[cfg(unix)]
    {
        runtime_dir.join(format!("{channel}.sock")).exists()
    }
    #[cfg(windows)]
    {
        runtime_dir.join(format!("{channel}.pipe")).exists()
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (runtime_dir, channel);
        false
    }
}

fn endpoints_present(runtime_dir: &Path) -> bool {
    endpoint_present(runtime_dir, "admin") || endpoint_present(runtime_dir, "data")
}

#[cfg(unix)]
fn library_lock_held(library: &Path) -> bool {
    let path = library.join("core.lock");
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true);
    match options.open(&path) {
        Ok(file) => {
            use std::os::unix::io::AsRawFd;
            let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if result == 0 {
                let _ = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
                false
            } else {
                let error = std::io::Error::last_os_error();
                error
                    .raw_os_error()
                    .is_some_and(|code| code == libc::EWOULDBLOCK || code == libc::EAGAIN)
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true,
    }
}

#[cfg(windows)]
fn library_lock_held(library: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    let path = library.join("core.lock");
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).share_mode(0);
    match options.open(&path) {
        Ok(_) => false,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true,
    }
}

#[cfg(not(any(unix, windows)))]
fn library_lock_held(_library: &Path) -> bool {
    false
}

fn wait_core_stopped(
    runtime_dir: &Path,
    library: &Path,
    timeout: Duration,
) -> Result<(), CliError> {
    let deadline = Instant::now() + timeout;
    loop {
        let endpoints = endpoints_present(runtime_dir);
        let lock_held = library_lock_held(library);
        if !endpoints && !lock_held {
            return Ok(());
        }
        if Instant::now() >= deadline {
            let mut reasons = Vec::new();
            if endpoints {
                reasons.push("runtime endpoints are still present");
            }
            if lock_held {
                reasons.push("library lock is still held");
            }
            return Err(CliError::new(format!(
                "timed out waiting for Core to stop ({})",
                reasons.join(", ")
            )));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn cmd_core_stop(runtime_dir: &Path, json_output: bool) -> Result<(), CliError> {
    let mut client = ApiClient::connect_admin(runtime_dir).map_err(|error| {
        CliError::new(format!(
            "Core is not running ({})",
            client_error_message(error)
        ))
    })?;
    let info = client
        .admin_server_info()
        .map_err(|error| CliError::new(client_error_message(error)))?;
    let library = PathBuf::from(&info.library_path);
    let core_runtime = PathBuf::from(&info.runtime_dir);
    let result = client
        .admin_shutdown()
        .map_err(|error| CliError::new(client_error_message(error)))?;
    wait_core_stopped(&core_runtime, &library, Duration::from_secs(10))?;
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

fn configure_detached(command: &mut Command) {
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
}

fn listen_addr_is_non_loopback(addr: Option<&str>) -> bool {
    addr.and_then(|value| value.parse::<std::net::SocketAddr>().ok())
        .is_some_and(|addr| !addr.ip().is_loopback())
}

#[allow(clippy::too_many_arguments)]
fn spawn_detached_core(
    binary: &Path,
    library: &Path,
    runtime: &Path,
    log_path: &Path,
    data_listen: Option<&str>,
    admin_listen: Option<&str>,
    preserve_remote_bind: bool,
) -> Result<std::process::Child, CliError> {
    ensure_runtime_dir(runtime)?;
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let log_file = options.open(log_path)?;
    let log_stdout = log_file.try_clone()?;
    let mut command = Command::new(binary);
    command
        .arg("--library")
        .arg(library)
        .arg("--runtime-dir")
        .arg(runtime);
    if let Some(addr) = data_listen {
        command.arg("--data-listen").arg(addr);
    }
    if let Some(addr) = admin_listen {
        command.arg("--admin-listen").arg(addr);
    }
    if preserve_remote_bind {
        // The running Core was started with an explicit non-loopback opt-in;
        // restart/upgrade keeps the same listener contract even when the CLI
        // process itself does not carry the variable.
        command.env("SHIORI_ALLOW_REMOTE_BIND", "1");
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_stdout))
        .stderr(Stdio::from(log_file));
    configure_detached(&mut command);
    spawn_detached_child(&mut command)
        .map_err(|error| CliError::new(format!("failed to start {}: {error}", binary.display())))
}

fn spawn_detached_child(command: &mut Command) -> std::io::Result<std::process::Child> {
    #[cfg(not(windows))]
    {
        command.spawn()
    }
    #[cfg(windows)]
    {
        windows_spawn::spawn(command)
    }
}

// A detached Core must not inherit the caller's standard handles. On Windows,
// the handles inherited from a pipeline stay open for the lifetime of Core,
// so a caller reading the CLI's stdout/stderr waits for EOF until its timeout
// even after `shiori core start` has returned.
#[cfg(windows)]
mod windows_spawn {
    use std::io;
    use std::process::{Child, Command};
    use std::sync::Mutex;

    use windows_sys::Win32::Foundation::{
        GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
        SetHandleInformation,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };

    static SPAWN_LOCK: Mutex<()> = Mutex::new(());

    struct StdHandleGuard {
        saved: Vec<(HANDLE, u32)>,
    }

    impl StdHandleGuard {
        fn clear() -> Self {
            let mut saved = Vec::new();
            for std_handle in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                let handle = unsafe { GetStdHandle(std_handle) };
                if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                    continue;
                }
                let mut flags = 0u32;
                if unsafe { GetHandleInformation(handle, &mut flags) } == 0 {
                    continue;
                }
                if flags & HANDLE_FLAG_INHERIT != 0
                    && unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } != 0
                {
                    saved.push((handle, flags));
                }
            }
            Self { saved }
        }
    }

    impl Drop for StdHandleGuard {
        fn drop(&mut self) {
            for (handle, flags) in &self.saved {
                unsafe {
                    SetHandleInformation(
                        *handle,
                        HANDLE_FLAG_INHERIT,
                        *flags & HANDLE_FLAG_INHERIT,
                    );
                }
            }
        }
    }

    pub(super) fn spawn(command: &mut Command) -> io::Result<Child> {
        let _lock = SPAWN_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let guard = StdHandleGuard::clear();
        let result = command.spawn();
        drop(guard);
        result
    }
}

enum CoreWaitFailure {
    Exited { code: u8, message: String },
    Timeout { message: String },
    Io(String),
}

fn wait_core_ready(
    child: &mut std::process::Child,
    runtime: &Path,
    log_path: &Path,
    timeout: Duration,
) -> Result<AdminServerInfo, CoreWaitFailure> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let tail = read_log_tail(log_path, 4096);
                let detail = if tail.is_empty() {
                    String::new()
                } else {
                    format!(": {tail}")
                };
                let code = status.code().unwrap_or(1).clamp(1, 255) as u8;
                return Err(CoreWaitFailure::Exited {
                    code,
                    message: format!("{status}{detail}"),
                });
            }
            Ok(None) => {}
            Err(error) => return Err(CoreWaitFailure::Io(error.to_string())),
        }
        let connected =
            ApiClient::connect_admin(runtime).and_then(|mut client| client.admin_server_info());
        if let Ok(info) = connected {
            return Ok(info);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let tail = read_log_tail(log_path, 4096);
            let detail = if tail.is_empty() {
                String::new()
            } else {
                format!(": {tail}")
            };
            return Err(CoreWaitFailure::Timeout {
                message: format!("timed out waiting for Core to become ready{detail}"),
            });
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn stop_running_core(
    runtime_dir: &Path,
    library_override: Option<&Path>,
) -> Result<(PathBuf, PathBuf, Option<String>, Option<String>), CliError> {
    let mut client = ApiClient::connect_admin(runtime_dir).map_err(|error| {
        CliError::new(format!(
            "Core is not running ({})",
            client_error_message(error)
        ))
    })?;
    let info = client
        .admin_server_info()
        .map_err(|error| CliError::new(client_error_message(error)))?;
    let library = PathBuf::from(&info.library_path);
    if let Some(requested) = library_override {
        let requested_abs =
            std::path::absolute(requested).unwrap_or_else(|_| requested.to_path_buf());
        let running_abs = std::path::absolute(&library).unwrap_or_else(|_| library.clone());
        let requested_canon =
            fs::canonicalize(&requested_abs).unwrap_or_else(|_| requested_abs.clone());
        let running_canon = fs::canonicalize(&running_abs).unwrap_or_else(|_| running_abs.clone());
        if requested_canon != running_canon {
            return Err(CliError::new(format!(
                "running Core serves library {}; requested {}",
                library.display(),
                requested.display()
            )));
        }
    }
    let runtime = PathBuf::from(&info.runtime_dir);
    let data_listen = info.data_listen.clone();
    let admin_listen = info.admin_listen.clone();
    client
        .admin_shutdown()
        .map_err(|error| CliError::new(client_error_message(error)))?;
    wait_core_stopped(&runtime, &library, Duration::from_secs(10))?;
    Ok((library, runtime, data_listen, admin_listen))
}

fn backup_dir_names(library: &Path) -> std::collections::BTreeSet<String> {
    let mut names = std::collections::BTreeSet::new();
    let Ok(entries) = fs::read_dir(library.join("backups")) else {
        return names;
    };
    for entry in entries.flatten() {
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false)
            && let Some(name) = entry.file_name().to_str()
            && name.starts_with("migration-v")
        {
            names.insert(name.to_string());
        }
    }
    names
}

fn latest_migration_backup(
    library: &Path,
    exclude: Option<&std::collections::BTreeSet<String>>,
) -> Option<PathBuf> {
    let backups = library.join("backups");
    let entries = fs::read_dir(&backups).ok()?;
    let mut candidates: Vec<(u64, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if !name.starts_with("migration-v") {
            continue;
        }
        if exclude.is_some_and(|excluded| excluded.contains(&name)) {
            continue;
        }
        let modified = entry
            .metadata()
            .ok()
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        candidates.push((modified, name, entry.path()));
    }
    candidates.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
    candidates.pop().map(|(_, _, path)| path)
}

fn print_core_ready_info(
    info: &AdminServerInfo,
    json_output: bool,
    tag: &str,
    pid: u32,
    migration_backup: Option<&Path>,
) -> Result<(), CliError> {
    if json_output {
        let mut value = serde_json::to_value(info)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        if let Some(object) = value.as_object_mut() {
            object.insert("started".to_string(), Value::Bool(true));
            object.insert(
                if tag == "restarted" {
                    "restarted".to_string()
                } else {
                    "upgraded".to_string()
                },
                Value::Bool(true),
            );
            object.insert("pid".to_string(), Value::from(pid));
            if let Some(backup) = migration_backup {
                let path = backup.to_string_lossy().into_owned();
                object.insert("migration_backup".to_string(), Value::String(path.clone()));
                object.insert("migration_backup_dir".to_string(), Value::String(path));
            }
        }
        print_json(&value)?;
        return Ok(());
    }
    if tag == "restarted" {
        println!("Core restarted (pid {pid})");
    } else {
        println!("Core upgraded (pid {pid})");
    }
    println!("Version: {}", info.server.server_version);
    println!("Library ID: {}", info.server.library_id);
    println!("Library: {}", info.library_path);
    println!("Runtime: {}", info.runtime_dir);
    println!("Schema version: {}", info.server.library_schema_version);
    if let Some(addr) = &info.data_listen {
        println!("Data listen: {addr}");
    }
    if let Some(addr) = &info.admin_listen {
        println!("Admin listen: {addr}");
    }
    if let Some(backup) = migration_backup {
        println!("Migration backup: {}", backup.display());
    }
    Ok(())
}

fn cmd_core_restart(
    runtime_dir: &Path,
    json_output: bool,
    library: Option<PathBuf>,
    timeout_seconds: Option<u64>,
) -> Result<(), CliError> {
    let timeout = Duration::from_secs(timeout_seconds.unwrap_or(10));
    let (library_path, runtime_path, data_listen, admin_listen) =
        stop_running_core(runtime_dir, library.as_deref())?;
    let preserve_remote_bind = listen_addr_is_non_loopback(data_listen.as_deref())
        || listen_addr_is_non_loopback(admin_listen.as_deref());
    let binary = core_binary()?;
    let log_path = runtime_path.join("core.log");
    let mut child = spawn_detached_core(
        &binary,
        &library_path,
        &runtime_path,
        &log_path,
        data_listen.as_deref(),
        admin_listen.as_deref(),
        preserve_remote_bind,
    )?;
    let pid = child.id();
    match wait_core_ready(&mut child, &runtime_path, &log_path, timeout) {
        Ok(info) => print_core_ready_info(&info, json_output, "restarted", pid, None),
        Err(CoreWaitFailure::Exited { code, message }) => Err(CliError::with_code(
            format!("Core exited before becoming ready: {message}"),
            code,
        )),
        Err(CoreWaitFailure::Timeout { message }) => Err(CliError::new(message)),
        Err(CoreWaitFailure::Io(message)) => {
            Err(CliError::new(format!("failed to wait for Core: {message}")))
        }
    }
}

fn resolve_upgrade_binary(explicit: Option<&Path>) -> Result<PathBuf, CliError> {
    if let Some(path) = explicit {
        if !path.is_file() {
            return Err(CliError::new(format!(
                "--core-bin does not point to a file: {}",
                path.display()
            )));
        }
        return Ok(path.to_path_buf());
    }
    core_binary()
}

fn cmd_core_upgrade(
    runtime_dir: &Path,
    json_output: bool,
    library: Option<PathBuf>,
    core_bin: Option<PathBuf>,
    timeout_seconds: Option<u64>,
) -> Result<(), CliError> {
    let timeout = Duration::from_secs(timeout_seconds.unwrap_or(10));
    let binary = resolve_upgrade_binary(core_bin.as_deref())?;
    let (library_path, runtime_path, data_listen, admin_listen) =
        stop_running_core(runtime_dir, library.as_deref())?;
    let preserve_remote_bind = listen_addr_is_non_loopback(data_listen.as_deref())
        || listen_addr_is_non_loopback(admin_listen.as_deref());
    let before_backups = backup_dir_names(&library_path);
    let log_path = runtime_path.join("core.log");
    let mut child = spawn_detached_core(
        &binary,
        &library_path,
        &runtime_path,
        &log_path,
        data_listen.as_deref(),
        admin_listen.as_deref(),
        preserve_remote_bind,
    )?;
    let pid = child.id();
    match wait_core_ready(&mut child, &runtime_path, &log_path, timeout) {
        Ok(info) => {
            let created_backup = latest_migration_backup(&library_path, Some(&before_backups));
            print_core_ready_info(
                &info,
                json_output,
                "upgraded",
                pid,
                created_backup.as_deref(),
            )
        }
        Err(CoreWaitFailure::Exited { code, message }) => {
            let latest = latest_migration_backup(&library_path, None);
            let backup_text = latest
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "none".to_string());
            Err(CliError::with_code(
                format!(
                    "Core upgrade failed with exit code {code}: {message}; latest migration backup: {backup_text}"
                ),
                code,
            ))
        }
        Err(CoreWaitFailure::Timeout { message }) => {
            let latest = latest_migration_backup(&library_path, None);
            let backup_text = latest
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "none".to_string());
            Err(CliError::with_code(
                format!("{message}; latest migration backup: {backup_text}"),
                1,
            ))
        }
        Err(CoreWaitFailure::Io(message)) => Err(CliError::new(format!(
            "failed to wait for upgraded Core: {message}"
        ))),
    }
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

fn session_expiry_text(session: &shiori_api::SessionInfo) -> &str {
    if session.never_expires {
        "unlimited"
    } else {
        session.expires_at.as_str()
    }
}

fn asset_class_name(class: AssetClass) -> &'static str {
    match class {
        AssetClass::StaticImage => "static_image",
        AssetClass::FrameSequence => "frame_sequence",
        AssetClass::Document => "document",
        AssetClass::TimedMedia => "timed_media",
        AssetClass::Model => "model",
        AssetClass::Bundle => "bundle",
        AssetClass::Opaque => "opaque",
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
        println!("Expires: {}", session_expiry_text(&result.session));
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
                session_expiry_text(&session)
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
            result.session.session_id,
            session_expiry_text(&result.session)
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

struct ImportPlanArgs {
    root_id: Option<String>,
    upload_id: Option<String>,
    manifest: PathBuf,
    preview_background: Option<String>,
    preview_columns: Option<u32>,
    idempotency_key: Option<String>,
}

fn cmd_import_plan(
    runtime_dir: &Path,
    json_output: bool,
    args: ImportPlanArgs,
) -> Result<(), CliError> {
    let manifest_bytes = fs::read(&args.manifest).map_err(|error| {
        CliError::new(format!(
            "failed to read manifest {}: {error}",
            args.manifest.display()
        ))
    })?;
    let manifest: ImportManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|error| CliError::new(format!("manifest is not valid JSON: {error}")))?;
    let preview_background = args
        .preview_background
        .as_deref()
        .map(parse_preview_background)
        .transpose()?;
    let preview_options = if preview_background.is_some() || args.preview_columns.is_some() {
        Some(ImportPreviewOptions {
            background: preview_background,
            columns: args.preview_columns,
            render_previews: None,
        })
    } else {
        None
    };
    let (root_id, upload_id) = source_selector_parts(args.root_id, args.upload_id)?;
    let params = ImportPlanParams {
        root_id,
        upload_id,
        manifest,
        preview_options,
    };
    let params_value = serde_json::to_value(&params)
        .map_err(|error| CliError::new(format!("request encode failed: {error}")))?;
    let mut client = admin_client(runtime_dir)?;
    let value = client
        .call_value(
            "assets.import.plan",
            params_value,
            args.idempotency_key.as_deref(),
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
                        "        {} sha={} bytes={} placement={} slots={} sequences={}",
                        asset_class_name(draft.asset_class),
                        draft.source_sha256,
                        draft.size_bytes,
                        draft.placement.path,
                        draft.frame_structure_summary.slot_count,
                        draft.sequences.len()
                    );
                    println!(
                        "        frame {}",
                        frame_structure_summary_text(&draft.frame_structure_summary)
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

fn print_media_index_job_human(result: &MediaIndexJobResult) {
    let warnings = if result.warnings.is_empty() {
        "-".to_string()
    } else {
        result
            .warnings
            .iter()
            .map(|warning| warning.code.clone())
            .collect::<Vec<_>>()
            .join(",")
    };
    println!(
        "Result: media_index asset_id={} version_id={} status={} source_digest={} tool_missing={} warnings=[{warnings}] checkpoints={} statistics={}",
        result.asset_id,
        result.version_id,
        result.status,
        result.source_digest,
        result.tool_missing,
        result.checkpoints.len(),
        content_compact_json(&result.statistics)
    );
    for (index, stage) in result.stages.iter().enumerate() {
        let stage_warnings = if stage.warnings.is_empty() {
            "-".to_string()
        } else {
            stage
                .warnings
                .iter()
                .map(|warning| warning.code.clone())
                .collect::<Vec<_>>()
                .join(",")
        };
        println!(
            "  stage[{index}]: stage={} status={} units={} frames={} warnings=[{stage_warnings}]",
            stage.stage, stage.status, stage.units, stage.frames
        );
    }
    print_media_index_checkpoints(&result.checkpoints);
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
        match result {
            JobResult::ExportAssets(result) => {
                println!(
                    "Result: export_assets delivery_id={} target_path={} manifest_sha256={} manifest_size_bytes={} success={} failure={} aborted={}",
                    result.delivery_id,
                    result.target_path,
                    result.manifest_sha256,
                    result.manifest_size_bytes,
                    result.success_count,
                    result.failure_count,
                    result.aborted
                );
                for item in &result.items {
                    let mut line = format!(
                        "  item[{}] asset_id={} version_id={} status={} output_count={} output_bytes={}",
                        item.index,
                        item.asset_id,
                        item.version_id,
                        item.status.as_str(),
                        item.output_count,
                        item.output_bytes
                    );
                    if let Some(error) = &item.error {
                        let reason = error
                            .details
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or(&error.message);
                        line.push_str(&format!(" error={}:{}", error.code.as_str(), reason));
                    }
                    println!("{line}");
                }
            }
            JobResult::SaveAs(result) => {
                println!(
                    "Result: save_as asset_id={} version_id={} asset_class={} source_asset_id={} source_version_id={} frame_count={} file_count={} created_blob_count={} total_bytes={}",
                    result.asset_id,
                    result.version_id,
                    asset_class_name(result.asset_class),
                    result.source_asset_id,
                    result.source_version_id,
                    result.frame_count,
                    result.file_count,
                    result.created_blob_count,
                    result.total_bytes
                );
            }
            JobResult::MediaIndex(result) => {
                print_media_index_job_human(result);
            }
            _ => {
                let text = serde_json::to_string_pretty(result).unwrap_or_default();
                println!("Result:\n{text}");
            }
        }
    }
    if let Some(error) = &job.error {
        let mut line = client_error_message(ClientError::Api(error.clone()));
        if let Some(reason) = error.details.get("reason").and_then(Value::as_str) {
            line.push_str(&format!(" reason={reason}"));
        }
        println!("Error: {line}");
    }
}

fn cmd_import_commit(
    runtime_dir: &Path,
    json_output: bool,
    draft_id: String,
    wait: bool,
    idempotency_key: Option<String>,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let result: ImportCommitResult = client
        .assets_import_commit(&ImportCommitParams { draft_id }, idempotency_key.as_deref())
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

fn rational_text(value: &Rational) -> String {
    format!("{}/{}", value.num, value.den)
}

fn timed_track_text(track: &TimedTrackView) -> String {
    let mut text = format!(
        "track_id={} kind={} codec={} stream_index={} time_base={} start_pts={}",
        track.track_id,
        track.kind.as_str(),
        track.codec,
        track.stream_index,
        rational_text(&track.time_base),
        track.start_pts
    );
    if let Some(duration_ms) = track.duration_ms {
        text.push_str(&format!(" duration_ms={duration_ms}"));
    }
    if let Some(frame_rate) = &track.frame_rate {
        text.push_str(&format!(" frame_rate={}", rational_text(frame_rate)));
    }
    if let (Some(width), Some(height)) = (track.width, track.height) {
        text.push_str(&format!(" size={width}x{height}"));
    }
    if let (Some(width), Some(height)) = (track.display_width, track.display_height) {
        text.push_str(&format!(" display={width}x{height}"));
    }
    if let Some(sar) = &track.sar {
        text.push_str(&format!(" sar={}", rational_text(sar)));
    }
    if let Some(rotation) = track.rotation {
        text.push_str(&format!(" rotation={rotation}"));
    }
    if let Some(language) = &track.language {
        text.push_str(&format!(" language={language}"));
    }
    text
}

fn timed_tools_text(tools: &[TimedToolRef]) -> String {
    if tools.is_empty() {
        return "-".to_string();
    }
    tools
        .iter()
        .map(|tool| format!("{}@{}", tool.id, tool.version))
        .collect::<Vec<_>>()
        .join(",")
}

fn print_timed_index_status(label: &str, index: &MediaIndexStatusView) {
    let warnings = if index.warnings.is_empty() {
        "-".to_string()
    } else {
        index
            .warnings
            .iter()
            .map(|warning| warning.code.clone())
            .collect::<Vec<_>>()
            .join(",")
    };
    println!(
        "{label}: version_id={} status={} source_digest={} job_id={} tools=[{}] warnings=[{warnings}] checkpoints={} statistics={} updated_at={}",
        index.version_id,
        index.status,
        index.source_digest,
        index.job_id.as_deref().unwrap_or("-"),
        timed_tools_text(&index.tools),
        index.checkpoints.len(),
        content_compact_json(&index.statistics),
        index.updated_at
    );
}

fn print_media_index_checkpoints(checkpoints: &[MediaIndexCheckpointView]) {
    for (index, checkpoint) in checkpoints.iter().enumerate() {
        let range = match (checkpoint.range_start_ms, checkpoint.range_end_ms) {
            (Some(start), Some(end)) => format!("{start}-{end}"),
            (Some(start), None) => format!("{start}-"),
            _ => "-".to_string(),
        };
        println!(
            "  checkpoint[{index}]: key={} track_id={} stage={} range_ms={range} status={} digest={} updated_at={}",
            checkpoint.checkpoint_key,
            checkpoint.track_id.as_deref().unwrap_or("-"),
            checkpoint.stage,
            checkpoint.status,
            checkpoint.output_digest.as_deref().unwrap_or("-"),
            checkpoint.updated_at
        );
    }
}

fn print_timed_preview_meta(meta: &TimedPreviewMeta) {
    let spec = &meta.spec;
    println!(
        "Timed: track_id={} time_base={} mapping_policy={} columns={} target_count={} extractor={}@{} tools=[{}]",
        meta.track_id,
        rational_text(&meta.time_base),
        meta.mapping_policy,
        meta.columns,
        meta.plan.target_count,
        meta.extractor.id,
        meta.extractor.version,
        timed_tools_text(&meta.tools)
    );
    let mut spec_text = format!(
        "Timed spec: start_ms={} end_ms={} sample_rate_hz={}",
        spec.start_ms,
        spec.end_ms,
        rational_text(&spec.sample_rate_hz)
    );
    if let Some(track_id) = &spec.track_id {
        spec_text.push_str(&format!(" track_id={track_id}"));
    }
    if let Some(playback_fps) = &spec.playback_fps {
        spec_text.push_str(&format!(" playback_fps={}", rational_text(playback_fps)));
    }
    println!("{spec_text}");
}

fn timed_match_text(label: &str, timed: &TimedMatch) -> String {
    let mut line = format!(
        "{label}: track_id={} track_kind={} start_ms={} end_ms={} hit_basis={}",
        timed.track_id,
        timed.track_kind.as_str(),
        timed.start_ms,
        timed.end_ms,
        timed.hit_basis.as_str()
    );
    if let Some(frame_key) = &timed.frame_key {
        line.push_str(&format!(" frame_key={frame_key}"));
    }
    if let Some(source_pts_ticks) = timed.source_pts_ticks {
        line.push_str(&format!(" source_pts_ticks={source_pts_ticks}"));
    }
    if let Some(time_base) = &timed.time_base {
        line.push_str(&format!(" time_base={}", rational_text(time_base)));
    }
    if let Some(unit_id) = &timed.unit_id {
        line.push_str(&format!(" unit_id={unit_id}"));
    }
    if let Some(similarity) = timed.similarity {
        line.push_str(&format!(" similarity={similarity}"));
    }
    line
}

fn print_timed_timeline(timeline: &ContentTimedTimeline) {
    println!(
        "Timed: duration_ms={} preview_via={} audition_via={} tracks={} timed_index={}",
        timeline
            .duration_ms
            .map(|value| value.to_string())
            .unwrap_or_else(|| "-".to_string()),
        timeline.preview_via,
        timeline.audition_via,
        timeline.tracks.len(),
        timeline
            .timed_index
            .as_ref()
            .map(|index| index.status.as_str())
            .unwrap_or("-")
    );
    for track in &timeline.tracks {
        println!("  {}", timed_track_text(track));
    }
    if let Some(index) = &timeline.timed_index {
        print_timed_index_status("  timed_index", index);
    }
    for count in &timeline.unit_counts {
        println!(
            "  timed_unit_count: track_id={} kind={} count={}",
            count.track_id.as_deref().unwrap_or("-"),
            count.kind,
            count.count
        );
    }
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
    if let Some(meta) = &manifest.timed {
        print_timed_preview_meta(meta);
    }
    if let Some(meta) = &manifest.model {
        for line in model_preview_meta_lines(meta) {
            println!("{line}");
        }
    }
    for frame in &manifest.frames {
        let mut line = format!(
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
        if let Some(target_time) = &frame.target_time {
            line.push_str(&format!(" target_time={}", rational_text(target_time)));
        }
        if let Some(target_time_ms) = frame.target_time_ms {
            line.push_str(&format!(" target_time_ms={target_time_ms}"));
        }
        if let Some(source_pts_ticks) = frame.source_pts_ticks {
            line.push_str(&format!(" source_pts_ticks={source_pts_ticks}"));
        }
        if let Some(source_pts_time_base) = &frame.source_pts_time_base {
            line.push_str(&format!(
                " source_pts_time_base={}",
                rational_text(source_pts_time_base)
            ));
        }
        if let Some(source_frame_key) = &frame.source_frame_key {
            line.push_str(&format!(" source_frame_key={source_frame_key}"));
        }
        if let Some(decode_index) = frame.decode_index {
            line.push_str(&format!(" decode_index={decode_index}"));
        }
        println!("{line}");
    }
}

fn content_parse_state_name(state: ContentParseState) -> &'static str {
    state.as_str()
}

fn content_preview_state_name(state: ContentPreviewState) -> &'static str {
    state.as_str()
}

fn content_preview_kind_name(kind: ContentPreviewKind) -> &'static str {
    match kind {
        ContentPreviewKind::DocumentText => "document_text",
        ContentPreviewKind::Table => "table",
        ContentPreviewKind::Subtitles => "subtitles",
        ContentPreviewKind::ArchiveEntries => "archive_entries",
        ContentPreviewKind::TimedTimeline => "timed_timeline",
        ContentPreviewKind::Model => "model",
        ContentPreviewKind::Unsupported => "unsupported",
    }
}

fn content_compact_json(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_string())
}

fn processor_ref_text(processor: Option<&shiori_api::ProcessorRef>) -> String {
    processor
        .map(|processor| format!("{}@{}", processor.id, processor.version))
        .unwrap_or_else(|| "-".to_string())
}

fn content_renderers_text(renderers: &[shiori_api::ContentRendererInfo]) -> String {
    if renderers.is_empty() {
        return "-".to_string();
    }
    renderers
        .iter()
        .map(|renderer| {
            let mut line = format!(
                "{}@{} subtype={} available={}",
                renderer.id, renderer.version, renderer.asset_subtype, renderer.available
            );
            if let Some(fallback) = &renderer.fallback {
                line.push_str(&format!(" fallback={fallback}"));
            }
            line
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn joined_or_dash(values: &[String]) -> String {
    if values.is_empty() {
        "-".to_string()
    } else {
        values.join(",")
    }
}

fn model_preview_meta_lines(meta: &ModelPreviewMeta) -> Vec<String> {
    let mut lines = vec![format!(
        "Model: family={} renderer={}@{} primary_renderer={} fallback={} selector={}",
        meta.family,
        meta.renderer.id,
        meta.renderer.version,
        processor_ref_text(meta.primary_renderer.as_ref()),
        meta.fallback.as_deref().unwrap_or("-"),
        content_compact_json(&serde_json::to_value(&meta.selector).unwrap_or(Value::Null))
    )];
    if !meta.views.is_empty() {
        lines.push(format!("  views: {}", meta.views.join(",")));
    }
    if let Some(skin) = &meta.skin {
        lines.push(format!("  skin: {skin}"));
    }
    if let Some(animation) = &meta.animation {
        lines.push(format!("  animation: {animation}"));
    }
    if let Some(expression) = &meta.expression {
        lines.push(format!("  expression: {expression}"));
    }
    if let Some(sample_ms) = meta.sample_ms {
        lines.push(format!("  sample_ms: {sample_ms}"));
    }
    if !meta.labels.is_empty() {
        lines.push(format!("  labels: {}", meta.labels.join(",")));
    }
    if !meta.warnings.is_empty() {
        lines.push(format!(
            "  warnings: {}",
            meta.warnings
                .iter()
                .map(|warning| warning.code.clone())
                .collect::<Vec<_>>()
                .join(",")
        ));
    }
    lines
}

fn model_texture_line(texture: &ContentModelTextureView) -> String {
    let mut line = format!(
        "  texture: role={} ordinal={} present={}",
        content_file_role_name(texture.file_role),
        texture.ordinal,
        texture.present
    );
    if let Some(relative_path) = &texture.relative_path {
        line.push_str(&format!(" relative_path={relative_path}"));
    }
    if let (Some(width), Some(height)) = (texture.width, texture.height) {
        line.push_str(&format!(" size={width}x{height}"));
    }
    line
}

fn model_summary_lines(summary: &ContentModelSummary) -> Vec<String> {
    let render_state = &summary.render_state;
    let mut lines = vec![
        format!(
            "  family={} format_id={} format_version={} readable={} renderable={}",
            summary.family,
            summary.format_id,
            summary.format_version.as_deref().unwrap_or("-"),
            summary.readable,
            summary.renderable
        ),
        format!(
            "  render_state: available={} state={} renderer={} reason={} fallback={}",
            render_state.available,
            render_state.state,
            processor_ref_text(render_state.renderer.as_ref()),
            render_state.reason.as_deref().unwrap_or("-"),
            render_state.fallback.as_deref().unwrap_or("-")
        ),
        format!(
            "  statistics: {}",
            content_compact_json(&summary.statistics)
        ),
        format!("  materials: {}", joined_or_dash(&summary.materials)),
        format!("  actions: {}", joined_or_dash(&summary.actions)),
        format!("  skins: {}", joined_or_dash(&summary.skins)),
        format!("  expressions: {}", joined_or_dash(&summary.expressions)),
        format!(
            "  motion_groups: {}",
            joined_or_dash(&summary.motion_groups)
        ),
        format!("  dependencies: {}", summary.dependencies.len()),
    ];
    for dependency in &summary.dependencies {
        let mut line = format!(
            "    dependency: kind={} path={} present={}",
            dependency.kind, dependency.path, dependency.present
        );
        if let Some(role) = dependency.file_role {
            line.push_str(&format!(" file_role={}", content_file_role_name(role)));
        }
        if dependency.file_ordinal != 0 {
            line.push_str(&format!(" file_ordinal={}", dependency.file_ordinal));
        }
        lines.push(line);
    }
    lines.push(format!("  textures: {}", summary.textures.len()));
    for texture in &summary.textures {
        lines.push(model_texture_line(texture));
    }
    lines
}

fn parse_content_preview_kind(value: &str) -> Result<ContentPreviewKind, CliError> {
    match value {
        "document_text" => Ok(ContentPreviewKind::DocumentText),
        "table" => Ok(ContentPreviewKind::Table),
        "subtitles" => Ok(ContentPreviewKind::Subtitles),
        "archive_entries" => Ok(ContentPreviewKind::ArchiveEntries),
        "timed_timeline" => Ok(ContentPreviewKind::TimedTimeline),
        "model" => Ok(ContentPreviewKind::Model),
        "unsupported" => Ok(ContentPreviewKind::Unsupported),
        other => Err(CliError::with_code(
            format!("invalid content preview kind `{other}`"),
            2,
        )),
    }
}

fn content_single_line(text: &str) -> String {
    text.replace('\r', "\\r").replace('\n', "\\n")
}

fn content_file_role_name(role: shiori_api::FileRole) -> &'static str {
    match role {
        shiori_api::FileRole::Primary => "primary",
        shiori_api::FileRole::Attachment => "attachment",
        shiori_api::FileRole::AtlasMetadata => "atlas_metadata",
        shiori_api::FileRole::Texture => "texture",
        shiori_api::FileRole::Skeleton => "skeleton",
        shiori_api::FileRole::Other => "other",
        shiori_api::FileRole::Manifest => "manifest",
        shiori_api::FileRole::Subtitle => "subtitle",
        shiori_api::FileRole::Model => "model",
        shiori_api::FileRole::Material => "material",
        shiori_api::FileRole::Animation => "animation",
        shiori_api::FileRole::Motion => "motion",
        shiori_api::FileRole::Expression => "expression",
    }
}

fn content_tool_text(tool: &ContentToolView) -> String {
    let mut text = format!(
        "{} required={} available={}",
        tool.id, tool.required, tool.available
    );
    if let Some(version) = &tool.version {
        text.push_str(&format!(" version={version}"));
    }
    text
}

fn content_tools_text(tools: &[ContentToolView]) -> String {
    if tools.is_empty() {
        return "-".to_string();
    }
    tools
        .iter()
        .map(content_tool_text)
        .collect::<Vec<_>>()
        .join("; ")
}

fn content_capability_text(capability: &ContentCapabilityView) -> String {
    format!(
        "supported={} asset_class={} format_id={} format_version={} subtype={} parse_state={} preview_state={} supported_versions=[{}] preview_via={} tools=[{}] limitations=[{}] message={}",
        capability.supported,
        asset_class_name(capability.asset_class),
        capability.format_id,
        capability.format_version.as_deref().unwrap_or("-"),
        capability.subtype.as_deref().unwrap_or("-"),
        content_parse_state_name(capability.parse_state),
        content_preview_state_name(capability.preview_state),
        capability.supported_versions.join(","),
        capability.preview_via.as_deref().unwrap_or("-"),
        content_tools_text(&capability.tools),
        capability.limitations.join("; "),
        capability.message
    )
}

fn content_profile_lines(profile: &ContentProfileView) -> Vec<String> {
    let mut lines = vec![
        format!("  format_id: {}", profile.format_id),
        format!(
            "  format_version: {}",
            profile.format_version.as_deref().unwrap_or("-")
        ),
        format!("  subtype: {}", profile.subtype.as_deref().unwrap_or("-")),
        format!("  parser: {}@{}", profile.parser_id, profile.parser_version),
        format!(
            "  parse_state: {}",
            content_parse_state_name(profile.parse_state)
        ),
        format!(
            "  preview_state: {}",
            content_preview_state_name(profile.preview_state)
        ),
        format!(
            "  statistics: {}",
            content_compact_json(&profile.statistics)
        ),
        format!(
            "  warnings: {}",
            if profile.warnings.is_empty() {
                "-".to_string()
            } else {
                profile
                    .warnings
                    .iter()
                    .map(|warning| warning.code.clone())
                    .collect::<Vec<_>>()
                    .join(",")
            }
        ),
        format!("  tools: {}", content_tools_text(&profile.tools)),
    ];
    if profile.dependencies.is_empty() {
        lines.push("  dependencies: -".to_string());
    } else {
        for dependency in &profile.dependencies {
            let mut line = format!(
                "  dependency: kind={} path={} present={}",
                dependency.kind, dependency.path, dependency.present
            );
            if let Some(role) = dependency.file_role {
                line.push_str(&format!(" file_role={}", content_file_role_name(role)));
            }
            if dependency.file_ordinal != 0 {
                line.push_str(&format!(" file_ordinal={}", dependency.file_ordinal));
            }
            lines.push(line);
        }
    }
    lines
}

fn content_unit_line(index: usize, unit: &ContentUnitView) -> String {
    let mut line = format!(
        "[{index}] unit_id={} kind={} order_index={} file_role={} text_length={} locator={}",
        unit.unit_id,
        unit.kind,
        unit.order_index,
        content_file_role_name(unit.file_role),
        unit.text_length,
        content_compact_json(&unit.locator)
    );
    if unit.ordinal != 0 {
        line.push_str(&format!(" ordinal={}", unit.ordinal));
    }
    if let Some(relative_path) = &unit.relative_path {
        line.push_str(&format!(" relative_path={relative_path}"));
    }
    if let Some(preview) = &unit.text_preview {
        line.push_str(&format!(" text_preview={}", content_single_line(preview)));
    }
    if let Some(text_sha256) = &unit.text_sha256 {
        line.push_str(&format!(" text_sha256={text_sha256}"));
    }
    if let Some(track_id) = &unit.track_id {
        line.push_str(&format!(" track_id={track_id}"));
    }
    if let Some(start_ms) = unit.start_ms {
        line.push_str(&format!(" start_ms={start_ms}"));
    }
    if let Some(end_ms) = unit.end_ms {
        line.push_str(&format!(" end_ms={end_ms}"));
    }
    line
}

fn print_content_units_page(page: &ContentUnitsPage) {
    println!("Asset: {}", page.asset_id);
    println!("Version: {}", page.version_id);
    println!(
        "Units: total={} returned={} has_more={} next_cursor={}",
        page.total,
        page.items.len(),
        page.has_more,
        page.next_cursor.as_deref().unwrap_or("-")
    );
    for (index, unit) in page.items.iter().enumerate() {
        println!("{}", content_unit_line(index, unit));
    }
}

fn print_content_formats_human(result: &ContentFormatsResult) {
    println!("Formats: {}", result.formats.len());
    for format in &result.formats {
        println!(
            "  format_id={} display_name=\"{}\" class={} subtype={} supported_versions=[{}] extensions=[{}] mime_types=[{}]",
            format.format_id,
            content_single_line(&format.display_name),
            asset_class_name(format.asset_class),
            format.subtype.as_deref().unwrap_or("-"),
            format.supported_versions.join(","),
            format.extensions.join(","),
            format.mime_types.join(",")
        );
        println!(
            "    parser={}@{} capabilities=parse:{},preview:{},frames:{},locations:{},export_source:{} tools=[{}] renderers=[{}] limitations=[{}]",
            format.parser.id,
            format.parser.version,
            format.capabilities.parse,
            format.capabilities.preview,
            format.capabilities.frames,
            format.capabilities.locations,
            format.capabilities.export_source,
            content_tools_text(&format.tools),
            content_renderers_text(&format.renderers),
            format.limitations.join("; ")
        );
    }
    println!("Asset classes: {}", result.asset_classes.len());
    for class in &result.asset_classes {
        println!(
            "  class_id={} label=\"{}\" supported={} frame_based={} formats=[{}] description=\"{}\"",
            class.class_id,
            content_single_line(&class.label),
            class.supported,
            class.frame_based,
            class.formats.join(","),
            content_single_line(&class.description)
        );
    }
}

fn print_content_inspect_human(result: &ContentInspectResult) {
    println!("Asset: {}", result.asset_id);
    println!("Version: {}", result.version_id);
    println!(
        "Capability: {}",
        content_capability_text(&result.capability)
    );
    println!("Profile:");
    for line in content_profile_lines(&result.profile) {
        println!("{line}");
    }
    println!(
        "Units summary: total={} text_units={} kinds={}",
        result.units_summary.total,
        result.units_summary.text_units,
        if result.units_summary.kinds.is_empty() {
            "-".to_string()
        } else {
            result
                .units_summary
                .kinds
                .iter()
                .map(|(kind, count)| format!("{kind}:{count}"))
                .collect::<Vec<_>>()
                .join(",")
        }
    );
    if !result.tracks.is_empty() {
        println!("Tracks: {}", result.tracks.len());
        for track in &result.tracks {
            println!("  {}", timed_track_text(track));
        }
    }
    if let Some(index) = &result.timed_index {
        print_timed_index_status("Timed index", index);
    }
    if let Some(model) = &result.model {
        println!("Model:");
        for line in model_summary_lines(model) {
            println!("{line}");
        }
    }
    if let Some(page) = &result.units {
        print_content_units_page(page);
    }
}

fn print_content_read_unit_human(result: &ContentReadUnitResult) {
    println!("Asset: {}", result.asset_id);
    println!("Version: {}", result.version_id);
    println!("Unit: {} kind={}", result.unit_id, result.kind);
    println!("Locator: {}", content_compact_json(&result.locator));
    print!("File: role={}", content_file_role_name(result.file_role));
    if result.ordinal != 0 {
        print!(" ordinal={}", result.ordinal);
    }
    if let Some(relative_path) = &result.relative_path {
        print!(" relative_path={relative_path}");
    }
    println!();
    println!(
        "Range: offset={} chars_returned={} total_chars={} truncated={} sha256={}",
        result.offset,
        result.chars_returned,
        result.total_chars,
        result.truncated,
        result.text_sha256.as_deref().unwrap_or("-")
    );
    println!("Text:");
    println!("{}", result.text);
}

fn print_content_preview_human(result: &ContentPreviewResult) {
    println!("Asset: {}", result.asset_id);
    println!("Version: {}", result.version_id);
    println!(
        "Format: {} subtype={} parse_state={} preview_state={} kind={} title={} truncated={}",
        result.format_id,
        result.subtype.as_deref().unwrap_or("-"),
        content_parse_state_name(result.parse_state),
        content_preview_state_name(result.preview_state),
        content_preview_kind_name(result.kind),
        result
            .title
            .as_deref()
            .map(content_single_line)
            .unwrap_or_else(|| "-".to_string()),
        result.truncated
    );
    println!(
        "Warnings: {}",
        if result.warnings.is_empty() {
            "-".to_string()
        } else {
            result
                .warnings
                .iter()
                .map(|warning| warning.code.clone())
                .collect::<Vec<_>>()
                .join(",")
        }
    );
    println!(
        "Capability: {}",
        content_capability_text(&result.capability)
    );
    if let Some(text) = &result.text {
        println!("Text: {}", content_single_line(text));
    }
    println!("Blocks: {}", result.blocks.len());
    for (index, block) in result.blocks.iter().enumerate() {
        let mut line = format!(
            "  [{index}] kind={} locator={} text={}",
            block.kind,
            content_compact_json(&block.locator),
            content_single_line(&block.text)
        );
        if let Some(unit_id) = &block.unit_id {
            line.push_str(&format!(" unit_id={unit_id}"));
        }
        if let Some(page) = block.page {
            line.push_str(&format!(" page={page}"));
        }
        println!("{line}");
    }
    println!("Sheets: {}", result.sheets.len());
    for (index, sheet) in result.sheets.iter().enumerate() {
        println!(
            "  [{index}] name={} columns={} rows={} truncated={}",
            content_single_line(&sheet.name),
            sheet.columns,
            sheet.rows.len(),
            sheet.truncated
        );
        for (row_index, row) in sheet.rows.iter().enumerate() {
            println!(
                "    row[{row_index}]: {}",
                row.iter()
                    .map(|cell| content_single_line(cell))
                    .collect::<Vec<_>>()
                    .join(" | ")
            );
        }
    }
    println!("Cues: {}", result.cues.len());
    for (index, cue) in result.cues.iter().enumerate() {
        let mut line = format!(
            "  [{index}] start_ms={} end_ms={} locator={} text={}",
            cue.start_ms,
            cue.end_ms,
            content_compact_json(&cue.locator),
            content_single_line(&cue.text)
        );
        if let Some(unit_id) = &cue.unit_id {
            line.push_str(&format!(" unit_id={unit_id}"));
        }
        println!("{line}");
    }
    println!("Entries: {}", result.entries.len());
    for (index, entry) in result.entries.iter().enumerate() {
        let mut line = format!(
            "  [{index}] path={} directory={} size_bytes={}",
            content_single_line(&entry.path),
            entry.directory,
            entry.size_bytes
        );
        if let Some(compressed_size) = entry.compressed_size {
            line.push_str(&format!(" compressed_size={compressed_size}"));
        }
        if let Some(compression) = &entry.compression {
            line.push_str(&format!(" compression={compression}"));
        }
        if let Some(text) = &entry.text {
            line.push_str(&format!(" text={}", content_single_line(text)));
        }
        println!("{line}");
    }
    if let Some(timeline) = &result.timed {
        print_timed_timeline(timeline);
    }
    if let Some(model) = &result.model {
        println!("Model:");
        for line in model_summary_lines(&model.summary) {
            println!("{line}");
        }
        println!("  previews: {}", model.previews.len());
        for (index, preview) in model.previews.iter().enumerate() {
            let mut line = format!(
                "    [{index}] preview_id={} kind={} renderer={}@{}",
                preview.preview_id,
                preview_kind_name(preview.kind),
                preview.renderer.id,
                preview.renderer.version
            );
            if let Some(fallback) = &preview.fallback {
                line.push_str(&format!(" fallback={fallback}"));
            }
            line.push_str(&format!(
                " selector={}",
                content_compact_json(&preview.selector)
            ));
            println!("{line}");
        }
    }
}

fn print_content_audition_human(result: &ContentAuditionResult) {
    println!("Asset: {}", result.asset_id);
    println!("Version: {}", result.version_id);
    println!("Track: {}", result.track_id);
    println!(
        "Format: {} mime={} sample_rate_hz={} channels={}",
        result.format, result.mime, result.sample_rate_hz, result.channels
    );
    println!(
        "Range: start_ms={} end_ms={} duration_ms={}",
        result.start_ms, result.end_ms, result.duration_ms
    );
    println!(
        "Clip: byte_length={} sha256={} cache_key={}",
        result.byte_length, result.sha256, result.cache_key
    );
    println!(
        "Processor: {}@{} tools=[{}]",
        result.processor.id,
        result.processor.version,
        timed_tools_text(&result.tools)
    );
    if result.data_base64.is_some() {
        println!("Audio bytes returned inline (base64); use --output <file> to save the WAV");
    } else {
        println!("Audio bytes omitted; pass --output <file> or --json to fetch the cached clip");
    }
}

fn cmd_content(
    runtime_dir: &Path,
    json_output: bool,
    command: ContentCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        ContentCommands::Formats => {
            let result = client
                .content_formats()
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_content_formats_human(&result);
            }
        }
        ContentCommands::Inspect {
            asset_id,
            version_id,
            include_units,
            units_limit,
            units_cursor,
        } => {
            let result = client
                .content_inspect(&ContentInspectParams {
                    asset_id,
                    version_id,
                    include_units: include_units.then_some(true),
                    units_limit,
                    units_cursor,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_content_inspect_human(&result);
            }
        }
        ContentCommands::Units {
            asset_id,
            version_id,
            kind,
            limit,
            cursor,
        } => {
            let result = client
                .content_units(&ContentUnitsParams {
                    asset_id,
                    version_id,
                    kind,
                    limit,
                    cursor,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_content_units_page(&result);
            }
        }
        ContentCommands::ReadUnit {
            asset_id,
            version_id,
            unit_id,
            offset,
            max_chars,
        } => {
            let result = client
                .content_read_unit(&ContentReadUnitParams {
                    asset_id,
                    version_id,
                    unit_id,
                    offset,
                    max_chars,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_content_read_unit_human(&result);
            }
        }
        ContentCommands::Preview {
            asset_id,
            version_id,
            unit_id,
            page,
            time_ms,
            max_chars,
            limit,
            kind,
            selector,
            skin,
            animation,
            expression,
            views,
            background,
            width,
            height,
            columns,
        } => {
            let preview_kind = match kind.as_deref() {
                Some(text) => Some(parse_content_preview_kind(text)?),
                None => None,
            };
            let has_flat_selector = skin.is_some()
                || animation.is_some()
                || expression.is_some()
                || !views.is_empty()
                || width.is_some()
                || height.is_some()
                || columns.is_some();
            let model_time = preview_kind == Some(ContentPreviewKind::Model) || has_flat_selector;
            let model_selector = if let Some(raw) = &selector {
                if has_flat_selector {
                    return Err(CliError::with_code(
                        "--selector cannot be combined with --skin/--animation/--expression/--view/--width/--height/--columns",
                        2,
                    ));
                }
                if model_time && time_ms.is_some() {
                    return Err(CliError::with_code(
                        "--selector cannot be combined with --time-ms (put sample_ms inside the selector)",
                        2,
                    ));
                }
                let value = load_json_or_file(raw, "selector")?;
                let selector: ModelPreviewSelector = serde_json::from_value(value)
                    .map_err(|error| CliError::new(format!("invalid model selector: {error}")))?;
                Some(selector)
            } else if has_flat_selector || model_time {
                let background = match background.as_deref() {
                    Some(text) => Some(parse_preview_background(text)?),
                    None => None,
                };
                Some(ModelPreviewSelector {
                    views: if views.is_empty() {
                        None
                    } else {
                        Some(views.clone())
                    },
                    skin: skin.clone(),
                    animation: animation.clone(),
                    expression: expression.clone(),
                    sample_ms: if model_time { time_ms } else { None },
                    background,
                    width,
                    height,
                    columns,
                })
            } else {
                None
            };
            let content_time_ms = if model_time {
                None
            } else {
                match time_ms {
                    Some(value) => Some(
                        u32::try_from(value)
                            .map_err(|_| CliError::with_code("--time-ms must fit in 32 bits", 2))?,
                    ),
                    None => None,
                }
            };
            let result = client
                .content_preview(&ContentPreviewParams {
                    asset_id,
                    version_id,
                    unit_id,
                    page,
                    time_ms: content_time_ms,
                    max_chars,
                    limit,
                    kind: preview_kind,
                    selector: model_selector,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_content_preview_human(&result);
            }
        }
        ContentCommands::Audition {
            asset_id,
            version_id,
            track_id,
            start_ms,
            end_ms,
            duration_ms,
            sample_rate_hz,
            channels,
            inline,
            output,
        } => {
            let want_data = inline || json_output || output.is_some();
            let result = client
                .content_audition(&ContentAuditionParams {
                    asset_id,
                    version_id,
                    track_id,
                    start_ms,
                    end_ms,
                    duration_ms,
                    sample_rate_hz,
                    channels,
                    inline: Some(want_data),
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if let Some(output) = &output {
                let data = result
                    .data_base64
                    .as_deref()
                    .ok_or_else(|| CliError::new("Core returned no audition audio data"))?;
                let bytes = decode_base64_std(data)?;
                write_local_file(output, &bytes)?;
            }
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_content_audition_human(&result);
                if let Some(output) = &output {
                    println!("Wrote WAV to {}", output.display());
                }
            }
        }
    }
    Ok(())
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

struct PreviewTimedArgs {
    asset_id: String,
    version_id: Option<String>,
    track_id: Option<String>,
    start_ms: u64,
    end_ms: u64,
    sample_rate_num: u64,
    sample_rate_den: u64,
    playback_fps_num: Option<u64>,
    playback_fps_den: Option<u64>,
    kind: String,
    columns: Option<u32>,
    background: Option<String>,
    inline: bool,
    output: Option<PathBuf>,
}

fn cmd_preview_timed(
    runtime_dir: &Path,
    json_output: bool,
    args: PreviewTimedArgs,
) -> Result<(), CliError> {
    let kind = match args.kind.as_str() {
        "filmstrip" => PreviewKind::Filmstrip,
        "contact_sheet" => PreviewKind::ContactSheet,
        other => {
            return Err(CliError::with_code(
                format!(
                    "invalid timed preview kind `{other}` (expected filmstrip or contact_sheet)"
                ),
                2,
            ));
        }
    };
    let background = match args.background.as_deref() {
        Some(text) => Some(parse_preview_background(text)?),
        None => None,
    };
    if args.sample_rate_num == 0 || args.sample_rate_den == 0 {
        return Err(CliError::with_code(
            "sample rate numerator and denominator must be positive",
            2,
        ));
    }
    match (args.playback_fps_num, args.playback_fps_den) {
        (Some(num), Some(den)) => {
            if num == 0 || den == 0 {
                return Err(CliError::with_code(
                    "playback fps numerator and denominator must be positive",
                    2,
                ));
            }
        }
        (None, None) => {}
        _ => {
            return Err(CliError::with_code(
                "--playback-fps-num and --playback-fps-den must be provided together",
                2,
            ));
        }
    }
    let mut client = admin_client(runtime_dir)?;
    let params = PreviewsTimedParams {
        asset_id: args.asset_id,
        version_id: args.version_id,
        track_id: args.track_id,
        kind: Some(kind),
        start_ms: args.start_ms,
        end_ms: args.end_ms,
        sample_rate_hz: Rational::new(args.sample_rate_num, args.sample_rate_den),
        columns: args.columns,
        background,
        inline: args.inline.then_some(true),
    };
    let result: PreviewsTimedResult = client
        .previews_timed(&params)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    let mut wrote = false;
    if let Some(output) = &args.output {
        let read = client
            .previews_read(&PreviewReadParams {
                preview_id: result.preview.preview_id.clone(),
            })
            .map_err(|error| CliError::new(client_error_message(error)))?;
        let bytes = decode_base64_std(&read.data_base64)?;
        write_local_file(output, &bytes)?;
        wrote = true;
    }
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        preview_manifest_human(&result.preview);
        if wrote {
            if let Some(output) = &args.output {
                println!("Wrote PNG to {}", output.display());
            }
        } else {
            println!("Use --output <path> to save the PNG, or --json for the manifest");
        }
    }
    Ok(())
}

struct PreviewModelArgs {
    asset_id: String,
    version_id: Option<String>,
    views: Vec<String>,
    skin: Option<String>,
    animation: Option<String>,
    expression: Option<String>,
    sample_ms: Option<u64>,
    background: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    columns: Option<u32>,
    inline: bool,
    output: Option<PathBuf>,
}

fn cmd_preview_model(
    runtime_dir: &Path,
    json_output: bool,
    args: PreviewModelArgs,
) -> Result<(), CliError> {
    let background = match args.background.as_deref() {
        Some(text) => Some(parse_preview_background(text)?),
        None => None,
    };
    let has_selector = !args.views.is_empty()
        || args.skin.is_some()
        || args.animation.is_some()
        || args.expression.is_some()
        || args.sample_ms.is_some()
        || background.is_some()
        || args.width.is_some()
        || args.height.is_some()
        || args.columns.is_some();
    let selector = if has_selector {
        Some(ModelPreviewSelector {
            views: if args.views.is_empty() {
                None
            } else {
                Some(args.views.clone())
            },
            skin: args.skin.clone(),
            animation: args.animation.clone(),
            expression: args.expression.clone(),
            sample_ms: args.sample_ms,
            background,
            width: args.width,
            height: args.height,
            columns: args.columns,
        })
    } else {
        None
    };
    let mut client = admin_client(runtime_dir)?;
    let params = PreviewsModelParams {
        asset_id: args.asset_id,
        version_id: args.version_id,
        selector,
        inline: args.inline.then_some(true),
    };
    let result: PreviewsModelResult = client
        .previews_model(&params)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    let mut wrote = false;
    if let Some(output) = &args.output {
        let read = client
            .previews_read(&PreviewReadParams {
                preview_id: result.preview.preview_id.clone(),
            })
            .map_err(|error| CliError::new(client_error_message(error)))?;
        let bytes = decode_base64_std(&read.data_base64)?;
        write_local_file(output, &bytes)?;
        wrote = true;
    }
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        preview_manifest_human(&result.preview);
        if wrote {
            if let Some(output) = &args.output {
                println!("Wrote PNG to {}", output.display());
            }
        } else {
            println!("Use --output <path> to save the PNG, or --json for the manifest");
        }
    }
    Ok(())
}

fn parse_batch_class(value: &str) -> Result<AssetClass, String> {
    match value {
        "static_image" => Ok(AssetClass::StaticImage),
        "frame_sequence" => Ok(AssetClass::FrameSequence),
        "document" => Ok(AssetClass::Document),
        "timed_media" => Ok(AssetClass::TimedMedia),
        "model" => Ok(AssetClass::Model),
        "bundle" => Ok(AssetClass::Bundle),
        "opaque" => Ok(AssetClass::Opaque),
        _ => Err(
            "expected static_image, frame_sequence, document, timed_media, model, bundle or opaque"
                .to_owned(),
        ),
    }
}

fn parse_task_kind_arg(value: &str) -> Result<TaskKind, CliError> {
    match value {
        "semantic_analysis" => Ok(TaskKind::SemanticAnalysis),
        "text_embedding" => Ok(TaskKind::TextEmbedding),
        "visual_embedding" => Ok(TaskKind::VisualEmbedding),
        "ocr" => Ok(TaskKind::Ocr),
        "transcription" => Ok(TaskKind::Transcription),
        other => Err(CliError::new(format!(
            "unknown task_kind `{other}`; expected semantic_analysis, text_embedding, visual_embedding, ocr or transcription"
        ))),
    }
}

fn ensure_switch_task_supported(task_kind: TaskKind) -> Result<(), CliError> {
    if task_kind == TaskKind::Transcription {
        return Err(CliError::with_code(
            "transcription does not use an index head; index switch is only supported for text_embedding and visual_embedding",
            2,
        ));
    }
    Ok(())
}

fn parse_provider_kind(value: &str) -> Result<AnalysisProviderKind, CliError> {
    match value {
        "http_json" => Ok(AnalysisProviderKind::HttpJson),
        other => Err(CliError::new(format!(
            "unknown provider kind `{other}`; expected http_json"
        ))),
    }
}

fn parse_deployment(value: &str) -> Result<AnalysisProviderDeployment, CliError> {
    match value {
        "external" => Ok(AnalysisProviderDeployment::External),
        "local" => Ok(AnalysisProviderDeployment::Local),
        "hybrid" => Ok(AnalysisProviderDeployment::Hybrid),
        other => Err(CliError::new(format!(
            "unknown deployment `{other}`; expected external, local or hybrid"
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
        MaintenanceCommands::RebuildIndex {
            scope,
            wait,
            timeout_seconds,
            idempotency_key,
        } => {
            let scope = match scope.as_deref() {
                None => None,
                Some("all") => Some(RebuildIndexScope::All),
                Some("search") => Some(RebuildIndexScope::Search),
                Some(other) => {
                    return Err(CliError::with_code(
                        format!("invalid scope `{other}` (expected all or search)"),
                        2,
                    ));
                }
            };
            let result = client
                .admin_maintenance_rebuild_index(
                    &RebuildIndexParams { scope },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if wait {
                let timeout = Duration::from_secs(timeout_seconds.unwrap_or(60));
                let deadline = Instant::now() + timeout;
                loop {
                    let diagnose = client
                        .admin_jobs_diagnose(&DiagnoseJobsParams {
                            job_id: None,
                            stale_after_seconds: None,
                            limit: Some(200),
                        })
                        .map_err(|error| CliError::new(client_error_message(error)))?;
                    let complete = rebuild_wait_complete(
                        diagnose.outbox.pending,
                        diagnose.reconcile.search_documents_reconcile,
                        &diagnose.queues,
                    );
                    if complete {
                        break;
                    }
                    if Instant::now() >= deadline {
                        return Err(CliError::with_code(
                            "timed out waiting for index rebuild",
                            1,
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_rebuild_index_result(&result);
            }
        }
    }
    Ok(())
}

fn is_derived_related_job_kind(kind: &str) -> bool {
    kind == "derived" || kind.starts_with("derived_") || kind.starts_with("derived.")
}

fn rebuild_wait_complete(
    outbox_pending: u64,
    search_documents_reconcile: bool,
    queues: &[shiori_api::JobDiagnoseQueue],
) -> bool {
    outbox_pending == 0
        && !search_documents_reconcile
        && !queues
            .iter()
            .any(|queue| is_derived_related_job_kind(&queue.kind))
}

fn print_rebuild_index_result(result: &RebuildIndexResult) {
    println!("scope={}", result.scope);
    println!(
        "cleared_search_documents={}",
        result.cleared_search_documents
    );
    println!("cleared_derived_outputs={}", result.cleared_derived_outputs);
    println!("cleared_outbox_entries={}", result.cleared_outbox_entries);
    println!("removed_preview_files={}", result.removed_preview_files);
    println!("cleared_analysis_units={}", result.cleared_analysis_units);
    println!(
        "cleared_analysis_results={}",
        result.cleared_analysis_results
    );
    println!(
        "cleared_analysis_vectors={}",
        result.cleared_analysis_vectors
    );
    println!("scheduled_version_stats={}", result.scheduled_version_stats);
    println!("scheduled_previews={}", result.scheduled_previews);
    println!(
        "search_documents_reconcile={}",
        result.search_documents_reconcile
    );
    println!("index_generation={}", result.index_generation);
}

fn cmd_analysis(
    runtime_dir: &Path,
    json_output: bool,
    command: AnalysisCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        AnalysisCommands::Provider { command } => match command {
            AnalysisProviderCommands::Set(args) => {
                let AnalysisProviderSetArgs {
                    provider_id,
                    kind,
                    endpoint,
                    model,
                    version,
                    capabilities,
                    cost_cents_per_call,
                    api_key_env,
                    enabled,
                    deployment,
                    local_capabilities,
                    shared_image_text_space,
                } = *args;
                let capabilities = capabilities
                    .iter()
                    .map(|value| match value.as_str() {
                        "multimodal_rerank" => Ok(TaskKind::MultimodalRerank),
                        _ => parse_task_kind_arg(value),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let local_capabilities = local_capabilities
                    .iter()
                    .map(|value| parse_task_kind_arg(value))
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
                    deployment: parse_deployment(&deployment)?,
                    local_capabilities,
                    shared_image_text_space,
                };
                let result = client
                    .analysis_provider_set(&params, None)
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    let local = if result.provider.local_capabilities.is_empty() {
                        "-".to_string()
                    } else {
                        result
                            .provider
                            .local_capabilities
                            .iter()
                            .map(|task| task.as_str())
                            .collect::<Vec<_>>()
                            .join(",")
                    };
                    println!(
                        "Provider {} configured: {} {}@{} enabled={} cost={}c deployment={} local_capabilities={} shared_image_text_space={}",
                        result.provider.provider_id,
                        result.provider.kind.as_str(),
                        result.provider.model,
                        result.provider.version,
                        result.provider.enabled,
                        result.provider.cost_cents_per_call,
                        result.provider.deployment.as_str(),
                        local,
                        result.provider.shared_image_text_space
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
                        let local = if provider.local_capabilities.is_empty() {
                            "-".to_string()
                        } else {
                            provider
                                .local_capabilities
                                .iter()
                                .map(|task| task.as_str())
                                .collect::<Vec<_>>()
                                .join(",")
                        };
                        println!(
                            "{} kind={} {}@{} capabilities={} cost={}c enabled={} api_key_env={} deployment={} local_capabilities={} shared_image_text_space={}",
                            provider.provider_id,
                            provider.kind.as_str(),
                            provider.model,
                            provider.version,
                            capabilities,
                            provider.cost_cents_per_call,
                            provider.enabled,
                            provider.api_key_env.as_deref().unwrap_or("-"),
                            provider.deployment.as_str(),
                            local,
                            provider.shared_image_text_space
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
        AnalysisCommands::Capabilities => {
            let result: AnalysisCapabilitiesResult = client
                .analysis_capabilities(&AnalysisCapabilitiesParams {})
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_analysis_capabilities_human(&result);
            }
            Ok(())
        }
        AnalysisCommands::Switch { command } => match command {
            AnalysisSwitchCommands::Preview {
                targets,
                asset_ids,
                asset_class,
                collection_id,
                retry_failed,
            } => {
                let targets = parse_switch_targets(&targets)?;
                for target in &targets {
                    ensure_switch_task_supported(target.task_kind)?;
                }
                let params = AnalysisSwitchParams {
                    targets,
                    asset_ids: (!asset_ids.is_empty()).then_some(asset_ids),
                    asset_class,
                    collection_id,
                    retry_failed: Some(retry_failed),
                };
                let result: AnalysisSwitchPreviewResult =
                    client
                        .analysis_switch_preview(&params)
                        .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    print_switch_preview_human(&result);
                }
                Ok(())
            }
            AnalysisSwitchCommands::Submit {
                targets,
                asset_ids,
                asset_class,
                collection_id,
                retry_failed,
                idempotency_key,
            } => {
                let targets = parse_switch_targets(&targets)?;
                for target in &targets {
                    ensure_switch_task_supported(target.task_kind)?;
                }
                let params = AnalysisSwitchParams {
                    targets,
                    asset_ids: (!asset_ids.is_empty()).then_some(asset_ids),
                    asset_class,
                    collection_id,
                    retry_failed: Some(retry_failed),
                };
                let result: AnalysisSwitchSubmitResult = client
                    .analysis_switch_submit(&params, idempotency_key.as_deref())
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    for target in &result.targets {
                        let submit = &target.submit;
                        println!(
                            "Switch build queued: job={} task={} provider={} model={}@{} space_id={} status={} units={} reused={} estimated={}c",
                            submit.job_id,
                            target.task_kind.as_str(),
                            target.provider_id,
                            target.model,
                            target.model_version,
                            target.space_id,
                            submit.status.as_str(),
                            submit.unit_count,
                            submit.reused_count,
                            submit.estimated_cost_cents
                        );
                    }
                }
                Ok(())
            }
            AnalysisSwitchCommands::Activate {
                task_kind,
                provider_id,
                expected_generation,
                allow_partial,
                idempotency_key,
            } => {
                let task_kind = parse_task_kind_arg(&task_kind)?;
                ensure_switch_task_supported(task_kind)?;
                let params = AnalysisSwitchActivateParams {
                    task_kind,
                    provider_id,
                    expected_generation,
                    allow_partial: allow_partial.then_some(true),
                };
                let result: IndexHeadView = client
                    .analysis_switch_activate(&params, idempotency_key.as_deref())
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    print_index_head_human("Head", &result);
                }
                Ok(())
            }
            AnalysisSwitchCommands::Rollback {
                task_kind,
                expected_generation,
                idempotency_key,
            } => {
                let task_kind = parse_task_kind_arg(&task_kind)?;
                ensure_switch_task_supported(task_kind)?;
                let params = AnalysisSwitchRollbackParams {
                    task_kind,
                    expected_generation,
                };
                let result: AnalysisSwitchRollbackResult = client
                    .analysis_switch_rollback(&params, idempotency_key.as_deref())
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else if let Some(head) = &result.head {
                    print_index_head_human("Head", head);
                } else {
                    println!(
                        "Rollback task={} fallback_to_policy={} (no active head)",
                        result.task_kind.as_str(),
                        result.fallback_to_policy
                    );
                }
                Ok(())
            }
        },
        AnalysisCommands::Index { command } => match command {
            AnalysisIndexCommands::Status { task_kind } => {
                let params = AnalysisIndexStatusParams {
                    task_kind: task_kind.as_deref().map(parse_task_kind_arg).transpose()?,
                };
                let result: AnalysisIndexStatusResult = client
                    .analysis_index_status(&params)
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    print_index_status_human(&result);
                }
                Ok(())
            }
            AnalysisIndexCommands::Compare {
                task_kind,
                provider_ids,
                from,
                to,
                samples,
                limit,
            } => {
                if !provider_ids.is_empty() && (from.is_some() || to.is_some()) {
                    return Err(CliError::new(
                        "--provider-ids cannot be combined with --from/--to",
                    ));
                }
                let (from, to) = if !provider_ids.is_empty() {
                    if provider_ids.len() != 2 {
                        return Err(CliError::new(
                            "--provider-ids requires exactly two IDs (from,to)",
                        ));
                    }
                    (
                        AnalysisCompareSelector {
                            provider_id: Some(provider_ids[0].clone()),
                            generation: None,
                            head: None,
                        },
                        AnalysisCompareSelector {
                            provider_id: Some(provider_ids[1].clone()),
                            generation: None,
                            head: None,
                        },
                    )
                } else {
                    match (from.as_deref(), to.as_deref()) {
                        (Some(from), Some(to)) => (
                            parse_compare_selector(from, "--from")?,
                            parse_compare_selector(to, "--to")?,
                        ),
                        _ => {
                            return Err(CliError::new(
                                "specify --provider-ids ID,ID or both --from and --to",
                            ));
                        }
                    }
                };
                let task_kind = parse_task_kind_arg(&task_kind)?;
                ensure_switch_task_supported(task_kind)?;
                let params = AnalysisCompareParams {
                    task_kind,
                    from,
                    to,
                    samples: parse_compare_samples(&samples)?,
                    limit,
                };
                let result = client
                    .analysis_index_compare(&params)
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    print_index_compare_human(&result);
                }
                Ok(())
            }
        },
    }
}

fn print_index_head_human(label: &str, head: &IndexHeadView) {
    let switch_job = head
        .active
        .switch_job_id
        .as_ref()
        .map(|job_id| format!(" switch_job_id={job_id}"))
        .unwrap_or_default();
    println!(
        "{label} task={} provider={} model={}@{} generation={} space_id={} activated_at={}{}",
        head.task_kind.as_str(),
        head.active.provider_id,
        head.active.model,
        head.active.model_version,
        head.active.generation,
        head.active.space_id,
        head.active.activated_at,
        switch_job
    );
    if let Some(previous) = &head.previous {
        println!(
            "  previous provider={} model={}@{} generation={} space_id={} activated_at={}",
            previous.provider_id,
            previous.model,
            previous.model_version,
            previous.generation,
            previous.space_id,
            previous.activated_at
        );
    }
}

fn print_analysis_capabilities_human(result: &AnalysisCapabilitiesResult) {
    for provider in &result.providers {
        let local_tasks = provider
            .tasks
            .iter()
            .filter(|task| task.locality.as_str() == "local")
            .map(|task| task.task_kind.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let external_tasks = provider
            .tasks
            .iter()
            .filter(|task| task.locality.as_str() == "external")
            .map(|task| task.task_kind.as_str())
            .collect::<Vec<_>>()
            .join(",");
        println!(
            "Provider {} deployment={} enabled={} model={}@{} shared_image_text_space={} local_tasks=[{}] external_tasks=[{}]",
            provider.provider_id,
            provider.deployment.as_str(),
            provider.enabled,
            provider.model,
            provider.model_version,
            provider.shared_image_text_space,
            local_tasks,
            external_tasks
        );
        for task in &provider.tasks {
            let dimensions = task
                .dimensions
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(",");
            println!(
                "  task {} locality={} requires_outbound={} space_id={} dimensions=[{}] dimension_consistent={}",
                task.task_kind.as_str(),
                task.locality.as_str(),
                task.requires_outbound,
                task.space_id.as_deref().unwrap_or("-"),
                dimensions,
                task.dimension_consistent
            );
        }
    }
    for task in &result.tasks {
        let generation = task
            .active_head_generation
            .map(|value| value.to_string())
            .unwrap_or_else(|| "-".to_string());
        println!(
            "Task {} provider_state={} provider={} model={}@{} space_id={} head_generation={} local={} requires_outbound={}",
            task.task_kind.as_str(),
            task.provider_state,
            task.active_provider_id.as_deref().unwrap_or("-"),
            task.active_model.as_deref().unwrap_or("-"),
            task.active_model_version.as_deref().unwrap_or("-"),
            task.active_space_id.as_deref().unwrap_or("-"),
            generation,
            task.local,
            task.requires_outbound
        );
    }
    for head in &result.active_heads {
        print_index_head_human("Active head", head);
    }
    println!(
        "Summary: total_active={} semantic_indexed={} text_vector_indexed={} visual_vector_indexed={}",
        result.summary.total_active,
        result.summary.semantic_indexed,
        result.summary.text_vector_indexed,
        result.summary.visual_vector_indexed
    );
    for coverage in &result.summary.task_coverage {
        println!(
            "  coverage {} covered={} partial={} waiting={} failed={} pending={} total={}",
            coverage.task_kind.as_str(),
            coverage.covered_assets,
            coverage.partial_assets,
            coverage.waiting_assets,
            coverage.failed_assets,
            coverage.pending_assets,
            coverage.total_active
        );
    }
}

fn print_switch_preview_human(result: &AnalysisSwitchPreviewResult) {
    for target in &result.targets {
        let generation = target
            .current_generation
            .map(|value| value.to_string())
            .unwrap_or_else(|| "-".to_string());
        println!(
            "Target task={} provider={} model={}@{} space_id={} current_generation={} eligible_assets={} pending_units={} reusable_units={} restricted_units={} estimated_calls={} estimated_cost_cents={} external_calls={} local_calls={} wait_reason={}",
            target.task_kind.as_str(),
            target.provider_id,
            target.model,
            target.model_version,
            target.space_id,
            generation,
            target.eligible_assets,
            target.pending_units,
            target.reusable_units,
            target.restricted_units,
            target.estimated_calls,
            target.estimated_cost_cents,
            target.external_calls,
            target.local_calls,
            target.wait_reason.as_deref().unwrap_or("-")
        );
        for excluded in &target.excluded {
            println!("  Excluded {} ({})", excluded.asset_id, excluded.reason);
        }
    }
    println!(
        "Summary: targets={} eligible_assets={} pending_units={} reusable_units={} restricted_units={} estimated_calls={} estimated_cost_cents={} external_calls={} local_calls={}",
        result.summary.targets,
        result.summary.eligible_assets,
        result.summary.pending_units,
        result.summary.reusable_units,
        result.summary.restricted_units,
        result.summary.estimated_calls,
        result.summary.estimated_cost_cents,
        result.summary.external_calls,
        result.summary.local_calls
    );
}

fn print_index_status_human(result: &AnalysisIndexStatusResult) {
    println!(
        "Usage today: day={} external_calls={} external_spent_cents={} local_calls={} local_spent_cents={}",
        result.usage_today.day,
        result.usage_today.external_calls,
        result.usage_today.external_spent_cents,
        result.usage_today.local_calls,
        result.usage_today.local_spent_cents
    );
    for status in &result.heads {
        match &status.head {
            Some(head) => print_index_head_human("Head", head),
            None => println!(
                "Head task={} none (policy resolution)",
                status.task_kind.as_str()
            ),
        }
        if let Some(build) = &status.build_job {
            println!(
                "  build_job job={} status={} progress={}/{} provider={} model={}@{} space_id={}",
                build.job_id,
                build.status.as_str(),
                build.progress.completed,
                build.progress.total,
                build.provider_id,
                build.model,
                build.model_version,
                build.space_id
            );
        }
        if let Some(coverage) = &status.coverage {
            println!(
                "  coverage total={} applicable={} covered={} partial={} pending={}",
                coverage.total_active,
                coverage.applicable_assets,
                coverage.covered_assets,
                coverage.partial_assets,
                coverage.pending_assets
            );
        }
        if let Some(coverage) = &status.previous_coverage {
            println!(
                "  previous_coverage total={} applicable={} covered={} partial={} pending={}",
                coverage.total_active,
                coverage.applicable_assets,
                coverage.covered_assets,
                coverage.partial_assets,
                coverage.pending_assets
            );
        }
    }
    for space in &result.spaces {
        let tasks = space
            .tasks
            .iter()
            .map(|task| task.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let dimensions = space
            .dimensions
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        println!(
            "Space {} provider={} model={}@{} tasks=[{}] shared_image_text_space={} active={} previous={} dimensions=[{}] dimension_consistent={}",
            space.space_id,
            space.provider_id,
            space.model,
            space.model_version,
            tasks,
            space.shared_image_text_space,
            space.active,
            space.previous,
            dimensions,
            space.dimension_consistent
        );
        for coverage in &space.coverage {
            println!(
                "  coverage {} total={} applicable={} covered={} partial={} pending={}",
                coverage.task_kind.as_str(),
                coverage.total_active,
                coverage.applicable_assets,
                coverage.covered_assets,
                coverage.partial_assets,
                coverage.pending_assets
            );
        }
        let usage = &space.usage;
        println!(
            "  usage calls={} succeeded={} failed={} unknown={} reserved={} cost_cents={} external_calls={} local_calls={} external_cost_cents={} local_cost_cents={}",
            usage.total_calls,
            usage.succeeded_calls,
            usage.failed_calls,
            usage.unknown_calls,
            usage.reserved_calls,
            usage.cost_cents,
            usage.external_calls,
            usage.local_calls,
            usage.external_cost_cents,
            usage.local_cost_cents
        );
    }
}

fn format_metric(value: Option<f64>) -> String {
    value
        .map(|value| format!("{value:.4}"))
        .unwrap_or_else(|| "-".to_string())
}

fn print_index_compare_human(result: &shiori_api::AnalysisIndexCompareResult) {
    let from_generation = result
        .from
        .generation
        .map(|value| value.to_string())
        .unwrap_or_else(|| "-".to_string());
    let to_generation = result
        .to
        .generation
        .map(|value| value.to_string())
        .unwrap_or_else(|| "-".to_string());
    println!(
        "Compare task={} k={} sample_hash={}",
        result.task_kind.as_str(),
        result.k,
        result.sample_hash
    );
    println!(
        "From: provider={} model={}@{} space_id={} generation={}",
        result.from.provider_id,
        result.from.model,
        result.from.model_version,
        result.from.space_id,
        from_generation
    );
    println!(
        "To: provider={} model={}@{} space_id={} generation={}",
        result.to.provider_id,
        result.to.model,
        result.to.model_version,
        result.to.space_id,
        to_generation
    );
    for (label, metrics) in [
        ("From metrics", &result.from_metrics),
        ("To metrics", &result.to_metrics),
    ] {
        println!(
            "{label}: queries={} recall_at_k={} mrr={} ndcg_at_k={} no_result_accuracy={} hard_constraint_violations={} provider_calls={} cost_cents={}",
            metrics.queries,
            format_metric(metrics.recall_at_k),
            format_metric(Some(metrics.mrr)),
            format_metric(metrics.ndcg_at_k),
            format_metric(Some(metrics.no_result_accuracy)),
            metrics.hard_constraint_violations,
            metrics.provider_calls,
            metrics.cost_cents
        );
    }
    println!(
        "Delta: recall_at_k={} mrr={} ndcg_at_k={} no_result_accuracy={} hard_constraint_violations={} provider_calls={} cost_cents={}",
        format_metric(result.delta.recall_at_k),
        format_metric(Some(result.delta.mrr)),
        format_metric(result.delta.ndcg_at_k),
        format_metric(Some(result.delta.no_result_accuracy)),
        result.delta.hard_constraint_violations,
        result.delta.provider_calls,
        result.delta.cost_cents
    );
    for note in &result.notes {
        println!("Note: {note}");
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
        println!("     asset_class: {}", asset_class_name(card.asset_class));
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
        if let Some(locations) = &card.content_locations {
            for location in locations {
                let mut line = format!(
                    "     content_location: unit_id={} kind={} locator={} snippet={} file_role={}",
                    location.unit_id,
                    location.kind,
                    content_compact_json(&location.locator),
                    content_single_line(&location.snippet),
                    content_file_role_name(location.file_role)
                );
                if location.ordinal != 0 {
                    line.push_str(&format!(" ordinal={}", location.ordinal));
                }
                if let Some(relative_path) = &location.relative_path {
                    line.push_str(&format!(" relative_path={relative_path}"));
                }
                if let Some(track_id) = &location.track_id {
                    line.push_str(&format!(" track_id={track_id}"));
                }
                if let Some(start_ms) = location.start_ms {
                    line.push_str(&format!(" start_ms={start_ms}"));
                }
                if let Some(end_ms) = location.end_ms {
                    line.push_str(&format!(" end_ms={end_ms}"));
                }
                println!("{line}");
            }
        }
        if let Some(timed) = &card.timed_match {
            println!("     {}", timed_match_text("timed_match", timed));
        }
        for (index, timed) in card.timed_matches.iter().enumerate() {
            println!(
                "     {}",
                timed_match_text(&format!("timed_matches[{index}]"), timed)
            );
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

fn parse_switch_targets(raw: &str) -> Result<Vec<AnalysisSwitchTarget>, CliError> {
    load_items_value(raw, "targets", "targets")?
        .into_iter()
        .map(|value| {
            serde_json::from_value::<AnalysisSwitchTarget>(value)
                .map_err(|error| CliError::new(format!("invalid switch target: {error}")))
        })
        .collect()
}

fn parse_compare_samples(raw: &str) -> Result<Vec<AnalysisCompareSample>, CliError> {
    load_items_value(raw, "samples", "samples")?
        .into_iter()
        .map(|value| {
            serde_json::from_value::<AnalysisCompareSample>(value)
                .map_err(|error| CliError::new(format!("invalid compare sample: {error}")))
        })
        .collect()
}

fn parse_compare_selector(raw: &str, flag: &str) -> Result<AnalysisCompareSelector, CliError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CliError::new(format!("{flag} must not be empty")));
    }
    if trimmed.starts_with('{') || Path::new(trimmed).is_file() {
        let value = load_json_or_file(trimmed, flag)?;
        return serde_json::from_value::<AnalysisCompareSelector>(value)
            .map_err(|error| CliError::new(format!("{flag} is not a valid selector: {error}")));
    }
    if let Some(provider_id) = trimmed.strip_prefix("provider:") {
        let provider_id = provider_id.trim();
        if provider_id.is_empty() {
            return Err(CliError::new(format!(
                "{flag} provider selector must not be empty"
            )));
        }
        return Ok(AnalysisCompareSelector {
            provider_id: Some(provider_id.to_string()),
            generation: None,
            head: None,
        });
    }
    if let Some(head) = trimmed.strip_prefix("head:") {
        let head = match head.trim() {
            "active" => AnalysisHeadSelector::Active,
            "previous" => AnalysisHeadSelector::Previous,
            other => {
                return Err(CliError::new(format!(
                    "{flag} head selector must be active or previous, got `{other}`"
                )));
            }
        };
        return Ok(AnalysisCompareSelector {
            provider_id: None,
            generation: None,
            head: Some(head),
        });
    }
    if let Some(generation) = trimmed.strip_prefix("generation:") {
        let generation = generation.trim().parse::<u32>().map_err(|_| {
            CliError::new(format!(
                "{flag} generation selector must be a positive integer"
            ))
        })?;
        if generation == 0 {
            return Err(CliError::new(format!(
                "{flag} generation selector must be a positive integer"
            )));
        }
        return Ok(AnalysisCompareSelector {
            provider_id: None,
            generation: Some(generation),
            head: None,
        });
    }
    Ok(AnalysisCompareSelector {
        provider_id: Some(trimmed.to_string()),
        generation: None,
        head: None,
    })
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
            approval_id,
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
                approval_id,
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
            approval_id,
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
                approval_id,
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

fn events_watch_human(result: &EventsWatchResult, epoch_change: Option<(u64, u64)>) {
    if let Some((previous, current)) = epoch_change {
        println!("stream_epoch_changed={previous}->{current}");
    }
    for event in &result.events {
        println!(
            "seq={} at={} event_type={} data={}",
            event.seq, event.at, event.event_type, event.data
        );
    }
    println!(
        "events={} next_seq={} latest_seq={} oldest_available_seq={} stream_epoch={} has_more={} gap={} timed_out={}",
        result.events.len(),
        result.next_seq,
        result.latest_seq,
        result.oldest_available_seq,
        result.stream_epoch,
        result.has_more,
        result.gap,
        result.timed_out
    );
}

fn cmd_events(
    runtime_dir: &Path,
    json_output: bool,
    command: EventsCommands,
) -> Result<(), CliError> {
    let EventsCommands::Watch {
        after_seq,
        limit,
        timeout_ms,
        follow,
    } = command;
    let mut client = admin_client(runtime_dir)?;
    let mut cursor = after_seq.unwrap_or(0);
    let mut seen_epoch: Option<u64> = None;
    loop {
        let result = client
            .events_watch(&EventsWatchParams {
                after_seq: Some(cursor),
                limit,
                timeout_ms,
            })
            .map_err(|error| CliError::new(client_error_message(error)))?;
        let epoch_change = seen_epoch
            .filter(|previous| *previous != result.stream_epoch)
            .map(|previous| (previous, result.stream_epoch));
        seen_epoch = Some(result.stream_epoch);
        if json_output {
            let value = serde_json::to_value(&result)
                .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
            print_json(&value)?;
        } else {
            events_watch_human(&result, epoch_change);
        }
        if result.next_seq > cursor {
            cursor = result.next_seq;
        }
        if !follow {
            break;
        }
        // A zero timeout cannot block; avoid spinning while following.
        if timeout_ms == Some(0) && result.events.is_empty() {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    Ok(())
}

fn cmd_conflict_decisions(
    runtime_dir: &Path,
    json_output: bool,
    command: ConflictDecisionCommands,
) -> Result<(), CliError> {
    let ConflictDecisionCommands::List {
        asset_id,
        kind,
        limit,
        cursor,
    } = command;
    let kind = match kind.as_deref() {
        None => None,
        Some("metadata") => Some(ConflictDecisionKind::Metadata),
        Some("frame_structure") => Some(ConflictDecisionKind::FrameStructure),
        Some(other) => {
            return Err(CliError::with_code(
                format!("invalid kind `{other}` (expected metadata or frame_structure)"),
                2,
            ));
        }
    };
    let mut client = admin_client(runtime_dir)?;
    let result: ConflictDecisionListResult = client
        .admin_conflict_decisions_list(&ConflictDecisionListParams {
            asset_id,
            kind,
            limit,
            cursor,
        })
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else if result.decisions.is_empty() {
        println!("No conflict decisions");
    } else {
        for decision in &result.decisions {
            let actor = decision.actor.to_string();
            let choices = Value::Array(decision.choices.clone()).to_string();
            let detail = decision.detail.to_string();
            println!(
                "decision_id={} kind={} asset_id={} base_ref={} expected_ref={} result_ref={} created_at={} actor={} choices={} detail={}",
                decision.decision_id,
                decision.kind.as_str(),
                decision.asset_id,
                decision.base_ref,
                decision.expected_ref,
                decision.result_ref.as_deref().unwrap_or("-"),
                decision.created_at,
                actor,
                choices,
                detail
            );
        }
        println!(
            "has_more={} decisions={}",
            result.has_more,
            result.decisions.len()
        );
        if let Some(next_cursor) = &result.next_cursor {
            println!("next_cursor={next_cursor}");
        }
    }
    Ok(())
}

fn parse_metadata_merge_choices(raw: &str) -> Result<Vec<MetadataMergeChoice>, CliError> {
    load_items_value(raw, "choices", "choices")?
        .into_iter()
        .map(|value| {
            serde_json::from_value::<MetadataMergeChoice>(value)
                .map_err(|error| CliError::new(format!("invalid metadata merge choice: {error}")))
        })
        .collect()
}

fn parse_frame_structure_merge_choices(
    raw: &str,
) -> Result<Vec<FrameStructureMergeChoice>, CliError> {
    load_items_value(raw, "choices", "choices")?
        .into_iter()
        .map(|value| {
            serde_json::from_value::<FrameStructureMergeChoice>(value).map_err(|error| {
                CliError::new(format!("invalid frame structure merge choice: {error}"))
            })
        })
        .collect()
}

fn metadata_merge_status_name(status: MetadataMergeStatus) -> &'static str {
    match status {
        MetadataMergeStatus::Merged => "merged",
        MetadataMergeStatus::WouldMerge => "would_merge",
        MetadataMergeStatus::NoChanges => "no_changes",
        MetadataMergeStatus::WouldNoChanges => "would_no_changes",
        MetadataMergeStatus::NeedsResolution => "needs_resolution",
    }
}

fn print_metadata_merge_human(result: &MetadataMergeResult) {
    println!("Status: {}", metadata_merge_status_name(result.status));
    println!("Asset: {}", result.asset_id);
    println!("Base revision: {}", result.base_revision);
    println!("Expected revision: {}", result.expected_revision);
    println!("Dry run: {}", result.dry_run);
    if let Some(revision) = result.revision {
        println!("Revision: {revision}");
    }
    if result.applied_fields.is_empty() {
        println!("Applied fields: none");
    } else {
        println!("Applied fields: {}", result.applied_fields.join(","));
    }
    if result.decisions.is_empty() {
        println!("Decisions: none");
    } else {
        println!("Decisions: {}", result.decisions.len());
        for decision in &result.decisions {
            let chosen = decision
                .chosen_value
                .as_ref()
                .map(Value::to_string)
                .unwrap_or_else(|| "-".to_string());
            println!(
                "  field={} decision={} chosen_value={chosen}",
                decision.field,
                decision.decision.as_str()
            );
        }
    }
    if result.conflicts.is_empty() {
        println!("Conflicts: none");
    } else {
        println!("Conflicts: {}", result.conflicts.len());
        for conflict in &result.conflicts {
            println!(
                "  field={} base={} local={} current={}",
                conflict.field, conflict.base, conflict.local, conflict.current
            );
        }
    }
    if let Some(metadata) = &result.metadata {
        println!("Metadata revision: {}", metadata.revision);
        if let Ok(Value::Object(fields)) = serde_json::to_value(&metadata.fields) {
            for (key, value) in fields {
                println!("  {key}: {value}");
            }
        }
    }
}

fn frame_structure_merge_status_name(status: FrameStructureMergeStatus) -> &'static str {
    match status {
        FrameStructureMergeStatus::Merged => "merged",
        FrameStructureMergeStatus::WouldMerge => "would_merge",
        FrameStructureMergeStatus::NoChanges => "no_changes",
        FrameStructureMergeStatus::WouldNoChanges => "would_no_changes",
    }
}

fn print_frame_structure_merge_human(result: &FrameStructureMergeResult) {
    println!(
        "Status: {}",
        frame_structure_merge_status_name(result.status)
    );
    println!("Asset: {}", result.asset_id);
    println!("Base version: {}", result.base_version_id);
    println!("Expected version: {}", result.expected_version_id);
    println!("Dry run: {}", result.dry_run);
    if let Some(version_id) = &result.version_id {
        println!("Version: {version_id}");
    }
    if let Some(version_number) = result.version_number {
        println!("Version number: {version_number}");
    }
    if let Some(summary) = &result.summary {
        println!("Summary: {}", frame_structure_summary_text(summary));
    }
    if let Some(diff) = &result.diff {
        println!("Diff: {}", frame_structure_diff_text(diff));
    }
    println!("Decisions: {}", result.decisions.len());
    for decision in &result.decisions {
        let field = decision.field.as_deref().unwrap_or("-");
        let value = decision
            .value
            .as_ref()
            .map(Value::to_string)
            .unwrap_or_else(|| "-".to_string());
        println!(
            "  field={field} decision={} value={value}",
            decision.decision.as_str()
        );
    }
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
        "export_assets" => Ok(JobKind::ExportAssets),
        "save_as" => Ok(JobKind::SaveAs),
        "media_index" => Ok(JobKind::MediaIndex),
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

fn print_job_diagnose_human(result: &JobDiagnoseResult) {
    println!(
        "server version={} library_id={} schema={} started_at={} derived_paused={} index_paused={} index_generation={}",
        result.server.server_version,
        result.server.library_id,
        result.server.library_schema_version,
        result.server.started_at,
        result.server.derived_paused,
        result.server.index_paused,
        result.server.index_generation
    );
    if result.queues.is_empty() {
        println!("queues=[]");
    } else {
        for queue in &result.queues {
            println!(
                "queue kind={} status={} count={} oldest_age_seconds={}",
                queue.kind, queue.status, queue.count, queue.oldest_age_seconds
            );
        }
    }
    println!(
        "outbox pending={} oldest_age_seconds={}",
        result.outbox.pending, result.outbox.oldest_age_seconds
    );
    println!(
        "reconcile search_documents_reconcile={}",
        result.reconcile.search_documents_reconcile
    );
    println!("registered_kinds={}", result.registered_kinds.join(","));
    println!("jobs_truncated={}", result.jobs_truncated);
    for job in &result.jobs {
        let mut line = format!(
            "job job_id={} kind={} status={} age_seconds={} stale={} attempts={} pending_items={} progress={}/{} created_at={}",
            job.job_id,
            job.kind,
            job.status,
            job.age_seconds,
            job.stale,
            job.attempts,
            job.pending_items,
            job.progress.completed,
            job.progress.total,
            job.created_at
        );
        if let Some(started_at) = &job.started_at {
            line.push_str(&format!(" started_at={started_at}"));
        }
        if let Some(finished_at) = &job.finished_at {
            line.push_str(&format!(" finished_at={finished_at}"));
        }
        if let Some(reason) = &job.error_reason {
            line.push_str(&format!(" error_reason={reason}"));
        }
        println!("{line}");
    }
    if result.findings.is_empty() {
        println!("findings=[]");
    } else {
        for finding in &result.findings {
            println!("finding code={} count={}", finding.code, finding.count);
        }
    }
}

fn cmd_job_diagnose(
    runtime_dir: &Path,
    json_output: bool,
    job_id: Option<String>,
    stale_after_seconds: Option<u64>,
    limit: Option<u32>,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let result = client
        .admin_jobs_diagnose(&DiagnoseJobsParams {
            job_id,
            stale_after_seconds,
            limit,
        })
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        print_job_diagnose_human(&result);
    }
    Ok(())
}

fn cmd_media(
    runtime_dir: &Path,
    json_output: bool,
    command: MediaCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        MediaCommands::Index { command } => match command {
            MediaIndexCommands::Submit {
                asset_id,
                version_id,
                force,
                wait,
                idempotency_key,
            } => {
                let result = client
                    .admin_media_index_submit(
                        &MediaIndexSubmitParams {
                            asset_id,
                            version_id,
                            force: force.then_some(true),
                        },
                        idempotency_key.as_deref(),
                    )
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if wait {
                    let job = wait_for_terminal_job(&mut client, &result.job_id)?;
                    if json_output {
                        let value = serde_json::to_value(&job).map_err(|error| {
                            CliError::new(format!("JSON encode failed: {error}"))
                        })?;
                        print_json(&value)?;
                    } else {
                        print_job_human(&job);
                    }
                } else if json_output {
                    let value = serde_json::to_value(&result)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    println!("job_id={}", result.job_id);
                    println!("asset_id={}", result.asset_id);
                    println!("version_id={}", result.version_id);
                    println!("reused={}", result.reused);
                }
            }
        },
    }
    Ok(())
}

fn source_selector_parts(
    root_id: Option<String>,
    upload_id: Option<String>,
) -> Result<(Option<String>, Option<String>), CliError> {
    match (root_id, upload_id) {
        (Some(root_id), None) => Ok((Some(root_id), None)),
        (None, Some(upload_id)) => Ok((None, Some(upload_id))),
        _ => Err(CliError::with_code(
            "exactly one of --root-id or --upload-id is required",
            2,
        )),
    }
}

fn upload_session_status_name(status: UploadSessionStatus) -> &'static str {
    match status {
        UploadSessionStatus::Open => "open",
        UploadSessionStatus::Sealed => "sealed",
        UploadSessionStatus::Consumed => "consumed",
        UploadSessionStatus::Cancelled => "cancelled",
    }
}

fn parse_upload_session_status(text: &str) -> Result<UploadSessionStatus, CliError> {
    match text {
        "open" => Ok(UploadSessionStatus::Open),
        "sealed" => Ok(UploadSessionStatus::Sealed),
        "consumed" => Ok(UploadSessionStatus::Consumed),
        "cancelled" => Ok(UploadSessionStatus::Cancelled),
        other => Err(CliError::with_code(
            format!(
                "invalid upload session status `{other}` (expected open, sealed, consumed or cancelled)"
            ),
            2,
        )),
    }
}

fn frame_structure_candidate_source_name(source: FrameStructureCandidateSource) -> &'static str {
    match source {
        FrameStructureCandidateSource::AtlasDescription => "atlas_description",
        FrameStructureCandidateSource::Detected => "detected",
        FrameStructureCandidateSource::Single => "single",
    }
}

fn frame_structure_mode_name(mode: FrameStructureMode) -> &'static str {
    match mode {
        FrameStructureMode::Single => "single",
        FrameStructureMode::Grid => "grid",
        FrameStructureMode::Explicit => "explicit",
        FrameStructureMode::Files => "files",
        FrameStructureMode::None => "none",
    }
}

fn lifecycle_state_name(state: LifecycleState) -> &'static str {
    match state {
        LifecycleState::Active => "active",
        LifecycleState::Trashed => "trashed",
        LifecycleState::Purged => "purged",
    }
}

fn lifecycle_item_status_name(status: LifecycleItemStatus) -> &'static str {
    match status {
        LifecycleItemStatus::Trashed => "trashed",
        LifecycleItemStatus::WouldTrash => "would_trash",
        LifecycleItemStatus::Restored => "restored",
        LifecycleItemStatus::WouldRestore => "would_restore",
        LifecycleItemStatus::Unchanged => "unchanged",
        LifecycleItemStatus::Failed => "failed",
    }
}

fn move_item_status_name(status: MoveAssetItemStatus) -> &'static str {
    match status {
        MoveAssetItemStatus::Moved => "moved",
        MoveAssetItemStatus::WouldMove => "would_move",
        MoveAssetItemStatus::Unchanged => "unchanged",
        MoveAssetItemStatus::WouldUnchanged => "would_unchanged",
        MoveAssetItemStatus::Failed => "failed",
    }
}

fn set_frame_structure_status_name(status: SetFrameStructureStatus) -> &'static str {
    match status {
        SetFrameStructureStatus::Updated => "updated",
        SetFrameStructureStatus::WouldUpdate => "would_update",
        SetFrameStructureStatus::Unchanged => "unchanged",
        SetFrameStructureStatus::WouldUnchanged => "would_unchanged",
    }
}

fn restore_version_status_name(status: RestoreVersionStatus) -> &'static str {
    match status {
        RestoreVersionStatus::Restored => "restored",
        RestoreVersionStatus::WouldRestore => "would_restore",
        RestoreVersionStatus::Unchanged => "unchanged",
        RestoreVersionStatus::WouldUnchanged => "would_unchanged",
    }
}

fn purge_item_status_name(status: PurgeItemStatus) -> &'static str {
    match status {
        PurgeItemStatus::Purged => "purged",
        PurgeItemStatus::WouldPurge => "would_purge",
        PurgeItemStatus::Failed => "failed",
    }
}

fn version_origin_name(origin: VersionOrigin) -> &'static str {
    match origin {
        VersionOrigin::Import => "import",
        VersionOrigin::ReplaceContent => "replace_content",
        VersionOrigin::Restore => "restore",
        VersionOrigin::StructureUpdate => "structure_update",
    }
}

fn frame_structure_summary_text(summary: &FrameStructureSummary) -> String {
    let mut parts = vec![format!(
        "mode={} slot_count={} empty_slot_count={}",
        frame_structure_mode_name(summary.mode),
        summary.slot_count,
        summary.empty_slot_count
    )];
    if let (Some(width), Some(height)) = (summary.cell_width, summary.cell_height) {
        parts.push(format!("cell={width}x{height}"));
    }
    if let Some(count) = summary.playback_frame_count {
        parts.push(format!("playback_frame_count={count}"));
    }
    if let Some(fps) = summary.fps {
        parts.push(format!("fps={fps}"));
    }
    if let Some(total) = summary.total_duration_ms {
        parts.push(format!("total_duration_ms={total}"));
    }
    if let Some(loop_play) = summary.loop_play {
        parts.push(format!("loop={loop_play}"));
    }
    if let Some(default_sequence) = &summary.default_sequence {
        parts.push(format!("default_sequence={default_sequence}"));
    }
    parts.join(" ")
}

fn frame_structure_diff_text(diff: &FrameStructureDiff) -> String {
    let frame_keys_added = serde_json::to_string(&diff.frame_keys_added).unwrap_or_default();
    let frame_keys_removed = serde_json::to_string(&diff.frame_keys_removed).unwrap_or_default();
    let frames_changed = serde_json::to_string(&diff.frames_changed).unwrap_or_default();
    let sequences_added = serde_json::to_string(&diff.sequences_added).unwrap_or_default();
    let sequences_removed = serde_json::to_string(&diff.sequences_removed).unwrap_or_default();
    let sequences_changed = serde_json::to_string(&diff.sequences_changed).unwrap_or_default();
    format!(
        "changed={} mode_changed={} grid_changed={} frame_keys_added={frame_keys_added} frame_keys_removed={frame_keys_removed} frames_changed={frames_changed} frames_reordered={} sequences_added={sequences_added} sequences_removed={sequences_removed} sequences_changed={sequences_changed}",
        diff.changed, diff.mode_changed, diff.grid_changed, diff.frames_reordered
    )
}

fn print_version_brief(version: &VersionView) {
    println!(
        "Version: {} number={} origin={}",
        version.version_id,
        version.version_number,
        version_origin_name(version.origin)
    );
    println!(
        "Frame: {}",
        frame_structure_summary_text(&version.frame_structure_summary)
    );
}

fn print_plan_human(plan: &PlannedVersion) {
    println!(
        "Plan: class={} files={} {}",
        asset_class_name(plan.asset_class),
        plan.file_refs.len(),
        frame_structure_summary_text(&plan.frame_structure_summary)
    );
}

fn print_asset_human(asset: &AssetView, suggestions: Option<&MachineSuggestions>) {
    println!("Asset: {}", asset.asset_id);
    println!("Class: {}", asset_class_name(asset.asset_class));
    println!(
        "Lifecycle: {}",
        lifecycle_state_name(asset.lifecycle.status)
    );
    if let Some(trashed_at) = &asset.lifecycle.trashed_at {
        println!("Trashed at: {trashed_at}");
    }
    if let Some(purge_after) = &asset.lifecycle.purge_after {
        println!("Purge after: {purge_after}");
    }
    println!("Placement: {}", asset.placement.path);
    println!("Current version: {}", asset.current_version_id);
    println!("Selected version: {}", asset.selected_version_id);
    println!("Metadata revision: {}", asset.metadata_revision);
    print_version_brief(&asset.version);
    println!("Files: {}", asset.version.file_refs.len());
    if let Some(suggestions) = suggestions {
        println!(
            "Suggestions: {}",
            serde_json::to_string(suggestions).unwrap_or_default()
        );
    }
}

fn print_upload_session_human(info: &UploadSessionInfo) {
    println!("upload_id={}", info.upload_id);
    println!("session_id={}", info.session_id.as_deref().unwrap_or("-"));
    println!("status={}", upload_session_status_name(info.status));
    println!("target_placement={}", info.target_placement.path);
    println!("created_at={}", info.created_at);
    println!("expires_at={}", info.expires_at);
    if let Some(sealed_at) = &info.sealed_at {
        println!("sealed_at={sealed_at}");
    }
    if let Some(consumed_at) = &info.consumed_at {
        println!("consumed_at={consumed_at}");
    }
    println!("files={}", info.files.len());
    for file in &info.files {
        println!(
            "  path={} size_bytes={} sha256={}",
            file.path,
            file.size_bytes,
            file.sha256.as_deref().unwrap_or("-")
        );
    }
}

fn encode_base64_std(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::with_capacity(bytes.len().div_ceil(3) * 4);
    let (chunks, remainder) = bytes.as_chunks::<3>();
    for chunk in chunks {
        let value = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | chunk[2] as u32;
        output.push(TABLE[((value >> 18) & 63) as usize] as char);
        output.push(TABLE[((value >> 12) & 63) as usize] as char);
        output.push(TABLE[((value >> 6) & 63) as usize] as char);
        output.push(TABLE[(value & 63) as usize] as char);
    }
    match remainder.len() {
        1 => {
            let value = (remainder[0] as u32) << 16;
            output.push(TABLE[((value >> 18) & 63) as usize] as char);
            output.push(TABLE[((value >> 12) & 63) as usize] as char);
            output.push('=');
            output.push('=');
        }
        2 => {
            let value = ((remainder[0] as u32) << 16) | ((remainder[1] as u32) << 8);
            output.push(TABLE[((value >> 18) & 63) as usize] as char);
            output.push(TABLE[((value >> 12) & 63) as usize] as char);
            output.push(TABLE[((value >> 6) & 63) as usize] as char);
            output.push('=');
        }
        _ => {}
    }
    output
}

fn upload_chunk_idempotency_key(base: &str, index: usize) -> String {
    let suffix = format!("-chunk-{index}");
    let max_prefix = 128usize.saturating_sub(suffix.chars().count());
    let prefix: String = base.chars().take(max_prefix).collect();
    format!("{prefix}{suffix}")
}

fn parse_files_arg(raw: &str) -> Result<Vec<FileSpec>, CliError> {
    load_items_value(raw, "files", "files")?
        .into_iter()
        .map(|value| {
            serde_json::from_value::<FileSpec>(value)
                .map_err(|error| CliError::new(format!("invalid file spec: {error}")))
        })
        .collect()
}

fn parse_frame_structure_arg(raw: &str) -> Result<FrameStructureSpec, CliError> {
    let value = load_json_or_file(raw, "frame structure")?;
    serde_json::from_value::<FrameStructureSpec>(value)
        .map_err(|error| CliError::new(format!("invalid frame structure: {error}")))
}

fn cmd_upload(
    runtime_dir: &Path,
    json_output: bool,
    command: UploadCommands,
) -> Result<(), CliError> {
    const UPLOAD_CHUNK_BYTES: usize = 2_000_000;
    let mut client = admin_client(runtime_dir)?;
    match command {
        UploadCommands::Create {
            session_id,
            target_placement,
            ttl_seconds,
            idempotency_key,
        } => {
            let params = CreateUploadSessionParams {
                session_id,
                target_placement: target_placement.map(|path| Placement { path }),
                ttl_seconds,
            };
            let result = client
                .admin_upload_session_create(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_upload_session_human(&result);
            }
        }
        UploadCommands::List { session_id, status } => {
            let status = status
                .as_deref()
                .map(parse_upload_session_status)
                .transpose()?;
            let result = client
                .admin_upload_session_list(&ListUploadSessionsParams { session_id, status })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else if result.sessions.is_empty() {
                println!("No upload sessions");
            } else {
                for (index, session) in result.sessions.iter().enumerate() {
                    if index > 0 {
                        println!();
                    }
                    print_upload_session_human(session);
                }
            }
        }
        UploadCommands::Put {
            upload_id,
            path,
            file,
            idempotency_key,
        } => {
            let bytes = fs::read(&file).map_err(|error| {
                CliError::new(format!(
                    "failed to read upload file {}: {error}",
                    file.display()
                ))
            })?;
            if bytes.is_empty() {
                return Err(CliError::new("upload file must not be empty"));
            }
            let mut offset = 0u64;
            let mut last: Option<UploadPutResult> = None;
            for (index, chunk) in bytes.chunks(UPLOAD_CHUNK_BYTES).enumerate() {
                let chunk_key = idempotency_key
                    .as_deref()
                    .map(|base| upload_chunk_idempotency_key(base, index));
                let result = client
                    .admin_upload_session_put(
                        &UploadPutParams {
                            upload_id: upload_id.clone(),
                            path: path.clone(),
                            offset,
                            data_base64: encode_base64_std(chunk),
                        },
                        chunk_key.as_deref(),
                    )
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                offset = result.received_offset;
                last = Some(result);
            }
            let Some(result) = last else {
                return Err(CliError::new("upload file must not be empty"));
            };
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!("upload_id={}", result.upload_id);
                println!("path={}", result.path);
                println!("size_bytes={}", result.size_bytes);
                println!("received_offset={}", result.received_offset);
            }
        }
        UploadCommands::Seal {
            upload_id,
            idempotency_key,
        } => {
            let result = client
                .admin_upload_session_seal(
                    &UploadSealParams { upload_id },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_upload_session_human(&result);
            }
        }
        UploadCommands::Cancel {
            upload_id,
            idempotency_key,
        } => {
            let result = client
                .admin_upload_session_cancel(
                    &UploadCancelParams { upload_id },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_upload_session_human(&result);
            }
        }
    }
    Ok(())
}

fn print_replace_content_human(result: &ReplaceContentResult) {
    println!("Asset: {}", result.asset_id);
    println!("Dry run: {}  Applied: {}", result.dry_run, result.applied);
    println!("Previous version: {}", result.previous_version_id);
    println!("Current version: {}", result.current_version_id);
    if let Some(new_version_id) = &result.new_version_id {
        println!("New version: {new_version_id}");
    }
    if let Some(version) = &result.version {
        print_version_brief(version);
    }
    if let Some(plan) = &result.plan {
        print_plan_human(plan);
    }
    for warning in &result.warnings {
        println!("Warning {}: {}", warning.code, warning.message);
    }
}

fn print_frame_structure_detect_human(result: &DetectFrameStructureResult) {
    println!("Source: {}", result.source);
    println!("Size: {}x{}", result.source_width, result.source_height);
    println!("SHA-256: {}", result.source_sha256);
    println!("Candidates: {}", result.candidates.len());
    for (index, candidate) in result.candidates.iter().enumerate() {
        println!(
            "[{index}] id={} source_kind={} confidence={} label={}",
            candidate.candidate_id,
            frame_structure_candidate_source_name(candidate.source_kind),
            candidate.confidence,
            candidate.label
        );
        println!(
            "    frame_structure={}",
            serde_json::to_string(&candidate.frame_structure).unwrap_or_default()
        );
        println!(
            "    summary: {}",
            frame_structure_summary_text(&candidate.frame_structure_summary)
        );
        for warning in &candidate.warnings {
            println!("    warning {}: {}", warning.code, warning.message);
        }
    }
}

fn print_set_frame_structure_human(result: &SetFrameStructureResult) {
    println!("Asset: {}", result.asset_id);
    println!(
        "Dry run: {}  Applied: {}  Changed: {}",
        result.dry_run, result.applied, result.changed
    );
    println!("Status: {}", set_frame_structure_status_name(result.status));
    println!("Previous version: {}", result.previous_version_id);
    println!("Current version: {}", result.current_version_id);
    if let Some(new_version_id) = &result.new_version_id {
        println!("New version: {new_version_id}");
    }
    if let Some(version) = &result.version {
        print_version_brief(version);
    }
    if let Some(plan) = &result.plan {
        print_plan_human(plan);
    }
    println!("Diff: {}", frame_structure_diff_text(&result.diff));
    for warning in &result.warnings {
        println!("Warning {}: {}", warning.code, warning.message);
    }
}

fn print_restore_version_human(result: &RestoreVersionResult) {
    println!("Asset: {}", result.asset_id);
    println!(
        "Dry run: {}  Applied: {}  Changed: {}",
        result.dry_run, result.applied, result.changed
    );
    println!("Status: {}", restore_version_status_name(result.status));
    println!("Previous version: {}", result.previous_version_id);
    println!("Current version: {}", result.current_version_id);
    println!("Restored from: {}", result.restored_from_version_id);
    if let Some(new_version_id) = &result.new_version_id {
        println!("New version: {new_version_id}");
    }
    if let Some(version) = &result.version {
        print_version_brief(version);
    }
    if let Some(plan) = &result.plan {
        print_plan_human(plan);
    }
    for warning in &result.warnings {
        println!("Warning {}: {}", warning.code, warning.message);
    }
}

fn print_move_batch_human(result: &MoveAssetsResult) {
    println!(
        "Status: {} (dry_run={}, success={}, failure={})",
        result.status.as_str(),
        result.dry_run,
        result.success_count,
        result.failure_count
    );
    for (index, item) in result.items.iter().enumerate() {
        let status = move_item_status_name(item.status);
        if item.ok {
            let placement = item
                .placement
                .as_ref()
                .map(|placement| placement.path.as_str())
                .unwrap_or("-");
            println!(
                "[{index}] asset={} status={status} applied={} changed={} placement={placement}",
                item.asset_id, item.applied, item.changed
            );
        } else {
            let error = item
                .error
                .as_ref()
                .map(|error| client_error_message(ClientError::Api(error.clone())))
                .unwrap_or_else(|| "internal: error".to_string());
            println!(
                "[{index}] asset={} status={status} error={error}",
                item.asset_id
            );
        }
    }
}

fn print_lifecycle_batch_human(result: &LifecycleBatchResult) {
    println!(
        "Status: {} (dry_run={}, success={}, failure={})",
        result.status.as_str(),
        result.dry_run,
        result.success_count,
        result.failure_count
    );
    if result.approval_required == Some(true) {
        let mut parts = vec!["approval_required=true".to_string()];
        if let Some(action) = &result.approval_action {
            parts.push(format!("approval_action={action}"));
        }
        if let Some(policy) = &result.policy {
            parts.push(format!("policy={policy}"));
        }
        if let Some(threshold) = result.threshold {
            parts.push(format!("threshold={threshold}"));
        }
        if let Some(planned) = result.planned_changes {
            parts.push(format!("planned_changes={planned}"));
        }
        if let Some(digest) = &result.preview_digest {
            parts.push(format!("preview_digest={digest}"));
        }
        println!("{}", parts.join(" "));
    }
    for (index, item) in result.items.iter().enumerate() {
        let status = lifecycle_item_status_name(item.status);
        if item.ok {
            let mut parts = vec![
                format!("asset={}", item.asset_id),
                format!("status={status}"),
                format!("applied={}", item.applied),
                format!("changed={}", item.changed),
            ];
            if let Some(lifecycle) = &item.lifecycle {
                parts.push(format!(
                    "lifecycle={}",
                    lifecycle_state_name(lifecycle.status)
                ));
            }
            if let Some(purge_after) = item.purge_after.as_deref().or_else(|| {
                item.lifecycle
                    .as_ref()
                    .and_then(|lifecycle| lifecycle.purge_after.as_deref())
            }) {
                parts.push(format!("purge_after={purge_after}"));
            }
            if let Some(placement) = &item.placement {
                parts.push(format!("placement={}", placement.path));
            }
            println!("[{index}] {}", parts.join(" "));
        } else {
            let error = item
                .error
                .as_ref()
                .map(|error| client_error_message(ClientError::Api(error.clone())))
                .unwrap_or_else(|| "internal: error".to_string());
            println!(
                "[{index}] asset={} status={status} error={error}",
                item.asset_id
            );
        }
    }
}

fn print_purge_batch_human(result: &PurgeBatchResult) {
    println!(
        "Status: {} (dry_run={}, success={}, failure={})",
        result.status.as_str(),
        result.dry_run,
        result.success_count,
        result.failure_count
    );
    for (index, item) in result.items.iter().enumerate() {
        let status = purge_item_status_name(item.status);
        if item.ok {
            let lifecycle = item
                .lifecycle
                .as_ref()
                .map(|lifecycle| lifecycle_state_name(lifecycle.status))
                .unwrap_or("-");
            println!(
                "[{index}] asset={} status={status} applied={} changed={} lifecycle={lifecycle}",
                item.asset_id, item.applied, item.changed
            );
        } else {
            let error = item
                .error
                .as_ref()
                .map(|error| client_error_message(ClientError::Api(error.clone())))
                .unwrap_or_else(|| "internal: error".to_string());
            println!(
                "[{index}] asset={} status={status} error={error}",
                item.asset_id
            );
        }
    }
}

fn cmd_asset(
    runtime_dir: &Path,
    json_output: bool,
    command: AssetCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        AssetCommands::Get {
            asset_id,
            version_id,
            include_suggestions,
        } => {
            let result = client
                .assets_get(&AssetsGetParams {
                    items: vec![AssetGetRequest {
                        asset_id,
                        version_id,
                    }],
                    include_suggestions: include_suggestions.then_some(true),
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            let failure = result.items.iter().find(|item| !item.ok).map(|item| {
                item.error
                    .as_ref()
                    .map(|error| client_error_message(ClientError::Api(error.clone())))
                    .unwrap_or_else(|| "asset lookup failed".to_string())
            });
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else if let Some(message) = &failure {
                return Err(CliError::new(message.clone()));
            } else {
                let item = result
                    .items
                    .first()
                    .ok_or_else(|| CliError::new("assets.get returned no item"))?;
                let asset = item
                    .asset
                    .as_ref()
                    .ok_or_else(|| CliError::new("assets.get returned no asset"))?;
                print_asset_human(asset, item.suggestions.as_ref());
            }
            if let Some(message) = failure {
                return Err(CliError::new(message));
            }
        }
        AssetCommands::MergeMetadata {
            asset_id,
            base_revision,
            expected_revision,
            patch,
            choices,
            dry_run,
            approval_id,
            idempotency_key,
        } => {
            let patch_value = load_json_or_file(&patch, "patch")?;
            if !patch_value.is_object() {
                return Err(CliError::with_code("--patch must be a JSON object", 2));
            }
            let patch = serde_json::from_value::<MetadataPatch>(patch_value)
                .map_err(|error| CliError::new(format!("invalid metadata patch: {error}")))?;
            let choices = choices
                .as_deref()
                .map(parse_metadata_merge_choices)
                .transpose()?;
            let params = MetadataMergeParams {
                asset_id,
                base_revision,
                expected_revision,
                patch,
                choices,
                approval_id,
                dry_run: dry_run.then_some(true),
            };
            let result = client
                .assets_merge_metadata(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_metadata_merge_human(&result);
            }
        }
        AssetCommands::MergeFrameStructure {
            asset_id,
            base_version_id,
            expected_version_id,
            frame_structure,
            choices,
            dry_run,
            idempotency_key,
        } => {
            let frame_structure = parse_frame_structure_arg(&frame_structure)?;
            let choices = choices
                .as_deref()
                .map(parse_frame_structure_merge_choices)
                .transpose()?;
            let params = FrameStructureMergeParams {
                asset_id,
                base_version_id,
                expected_version_id,
                frame_structure,
                choices,
                dry_run: dry_run.then_some(true),
            };
            let result = client
                .assets_merge_frame_structure(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_frame_structure_merge_human(&result);
            }
        }
        AssetCommands::Detect {
            root_id,
            upload_id,
            source,
        } => {
            let (root_id, upload_id) = source_selector_parts(root_id, upload_id)?;
            let result = client
                .assets_frame_structure_detect(&DetectFrameStructureParams {
                    root_id,
                    upload_id,
                    source,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_frame_structure_detect_human(&result);
            }
        }
        AssetCommands::ReplaceContent {
            asset_id,
            expected_version,
            root_id,
            upload_id,
            source,
            files,
            frame_structure,
            reuse_frame_structure,
            dry_run,
            idempotency_key,
        } => {
            let (root_id, upload_id) = source_selector_parts(root_id, upload_id)?;
            let files = files.as_deref().map(parse_files_arg).transpose()?;
            let frame_structure = frame_structure
                .as_deref()
                .map(parse_frame_structure_arg)
                .transpose()?;
            let params = ReplaceContentParams {
                asset_id,
                expected_version,
                root_id,
                upload_id,
                source,
                files,
                frame_structure,
                reuse_frame_structure: reuse_frame_structure.then_some(true),
                dry_run: Some(dry_run),
            };
            let result = client
                .assets_replace_content(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_replace_content_human(&result);
            }
        }
        AssetCommands::SetFrameStructure {
            asset_id,
            expected_version,
            frame_structure,
            dry_run,
            idempotency_key,
        } => {
            let frame_structure = parse_frame_structure_arg(&frame_structure)?;
            let params = SetFrameStructureParams {
                asset_id,
                expected_version,
                frame_structure,
                dry_run: Some(dry_run),
            };
            let result = client
                .assets_set_frame_structure(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_set_frame_structure_human(&result);
            }
        }
        AssetCommands::RestoreVersion {
            asset_id,
            expected_version,
            version_id,
            dry_run,
            idempotency_key,
        } => {
            let params = RestoreVersionParams {
                asset_id,
                expected_version,
                version_id,
                dry_run: Some(dry_run),
            };
            let result = client
                .assets_restore_version(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_restore_version_human(&result);
            }
        }
        AssetCommands::Move {
            items,
            asset_id,
            placement,
            expected_version,
            expected_placement,
            dry_run,
            idempotency_key,
        } => {
            let items = match items {
                Some(raw) => {
                    if asset_id.is_some()
                        || placement.is_some()
                        || expected_version.is_some()
                        || expected_placement.is_some()
                    {
                        return Err(CliError::with_code(
                            "--items cannot be combined with single-item options",
                            2,
                        ));
                    }
                    load_items_value(&raw, "items", "items")?
                        .into_iter()
                        .map(|value| {
                            serde_json::from_value::<MoveAssetItem>(value).map_err(|error| {
                                CliError::new(format!("invalid move item: {error}"))
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()?
                }
                None => {
                    let asset_id = asset_id.ok_or_else(|| {
                        CliError::with_code("--asset-id or --items is required", 2)
                    })?;
                    let placement = placement.ok_or_else(|| {
                        CliError::with_code("--placement is required with --asset-id", 2)
                    })?;
                    vec![MoveAssetItem {
                        asset_id,
                        expected_version,
                        expected_placement: expected_placement.map(|path| Placement { path }),
                        placement: Placement { path: placement },
                    }]
                }
            };
            let params = MoveAssetsParams {
                dry_run: Some(dry_run),
                items,
            };
            let result = client
                .assets_move(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_move_batch_human(&result);
            }
        }
        AssetCommands::Trash {
            items,
            asset_id,
            expected_version,
            approval_id,
            dry_run,
            idempotency_key,
        } => {
            let items = match items {
                Some(raw) => {
                    if asset_id.is_some() || expected_version.is_some() {
                        return Err(CliError::with_code(
                            "--items cannot be combined with single-item options",
                            2,
                        ));
                    }
                    load_items_value(&raw, "items", "items")?
                        .into_iter()
                        .map(|value| {
                            serde_json::from_value::<LifecycleItemRequest>(value).map_err(|error| {
                                CliError::new(format!("invalid lifecycle item: {error}"))
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()?
                }
                None => {
                    let asset_id = asset_id.ok_or_else(|| {
                        CliError::with_code("--asset-id or --items is required", 2)
                    })?;
                    vec![LifecycleItemRequest {
                        asset_id,
                        expected_version,
                        placement: None,
                    }]
                }
            };
            let params = LifecycleBatchParams {
                approval_id,
                dry_run: Some(dry_run),
                items,
            };
            let result = client
                .assets_trash(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_lifecycle_batch_human(&result);
            }
        }
        AssetCommands::Restore {
            items,
            asset_id,
            expected_version,
            placement,
            dry_run,
            idempotency_key,
        } => {
            let items = match items {
                Some(raw) => {
                    if asset_id.is_some() || expected_version.is_some() || placement.is_some() {
                        return Err(CliError::with_code(
                            "--items cannot be combined with single-item options",
                            2,
                        ));
                    }
                    load_items_value(&raw, "items", "items")?
                        .into_iter()
                        .map(|value| {
                            serde_json::from_value::<LifecycleItemRequest>(value).map_err(|error| {
                                CliError::new(format!("invalid lifecycle item: {error}"))
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()?
                }
                None => {
                    let asset_id = asset_id.ok_or_else(|| {
                        CliError::with_code("--asset-id or --items is required", 2)
                    })?;
                    vec![LifecycleItemRequest {
                        asset_id,
                        expected_version,
                        placement: placement.map(|path| Placement { path }),
                    }]
                }
            };
            let params = LifecycleBatchParams {
                approval_id: None,
                dry_run: Some(dry_run),
                items,
            };
            let result = client
                .assets_restore(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_lifecycle_batch_human(&result);
            }
        }
        AssetCommands::SaveAs {
            asset_id,
            version_id,
            selection,
            placement,
            metadata,
            delivery_id,
            delivery_item_index,
            wait,
            idempotency_key,
        } => {
            let mut params = serde_json::Map::new();
            params.insert("asset_id".to_string(), Value::String(asset_id));
            if let Some(version_id) = version_id {
                params.insert("version_id".to_string(), Value::String(version_id));
            }
            if let Some(selection) = selection {
                params.insert(
                    "selection".to_string(),
                    load_json_or_file(&selection, "selection")?,
                );
            }
            if let Some(placement) = placement {
                params.insert("placement".to_string(), json!({ "path": placement }));
            }
            if let Some(metadata) = metadata {
                params.insert(
                    "metadata".to_string(),
                    load_json_or_file(&metadata, "metadata")?,
                );
            }
            if let Some(delivery_id) = delivery_id {
                params.insert("delivery_id".to_string(), Value::String(delivery_id));
            }
            if let Some(delivery_item_index) = delivery_item_index {
                params.insert(
                    "delivery_item_index".to_string(),
                    json!(delivery_item_index),
                );
            }
            let result: SaveAsSubmitResult = client
                .call_with_key(
                    "assets.save_as",
                    &Value::Object(params),
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if wait {
                let job = wait_for_terminal_job(&mut client, &result.job_id)?;
                if json_output {
                    let value = serde_json::to_value(&job)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    print_job_human(&job);
                }
                if job.status != JobStatus::Succeeded {
                    return Err(CliError::new(format!(
                        "save_as job failed: {}",
                        result.job_id
                    )));
                }
            } else if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!("job_id={}", result.job_id);
                println!("status={}", result.status.as_str());
            }
        }
    }
    Ok(())
}

fn print_retention_policy_human(policy: &RetentionPolicy) {
    println!("trash_retention_seconds={}", policy.trash_retention_seconds);
    println!("updated_at={}", policy.updated_at.as_deref().unwrap_or("-"));
}

fn cmd_retention(
    runtime_dir: &Path,
    json_output: bool,
    command: RetentionCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        RetentionCommands::Get => {
            let policy = client
                .admin_retention_get()
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&policy)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_retention_policy_human(&policy);
            }
        }
        RetentionCommands::Set {
            trash_retention_seconds,
            idempotency_key,
        } => {
            let policy = client
                .admin_retention_set(
                    &SetRetentionPolicyParams {
                        trash_retention_seconds,
                    },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&policy)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_retention_policy_human(&policy);
            }
        }
        RetentionCommands::Purge {
            items,
            asset_id,
            expected_version,
            dry_run,
            idempotency_key,
        } => {
            let items = match items {
                Some(raw) => {
                    if asset_id.is_some() || expected_version.is_some() {
                        return Err(CliError::with_code(
                            "--items cannot be combined with single-item options",
                            2,
                        ));
                    }
                    load_items_value(&raw, "items", "items")?
                        .into_iter()
                        .map(|value| {
                            serde_json::from_value::<PurgeRetentionItem>(value).map_err(|error| {
                                CliError::new(format!("invalid purge item: {error}"))
                            })
                        })
                        .collect::<Result<Vec<_>, _>>()?
                }
                None => {
                    let asset_id = asset_id.ok_or_else(|| {
                        CliError::with_code("--asset-id or --items is required", 2)
                    })?;
                    vec![PurgeRetentionItem {
                        asset_id,
                        expected_version,
                    }]
                }
            };
            let params = PurgeRetentionParams {
                dry_run: Some(dry_run),
                items,
            };
            let result = client
                .admin_retention_purge(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_purge_batch_human(&result);
            }
        }
    }
    Ok(())
}

fn parse_delivery_status(text: &str) -> Result<DeliveryStatus, CliError> {
    match text {
        "queued" => Ok(DeliveryStatus::Queued),
        "running" => Ok(DeliveryStatus::Running),
        "delivered" => Ok(DeliveryStatus::Delivered),
        "failed" => Ok(DeliveryStatus::Failed),
        other => Err(CliError::with_code(
            format!("invalid delivery status `{other}`"),
            2,
        )),
    }
}

fn delivery_status_name(status: DeliveryStatus) -> &'static str {
    status.as_str()
}

fn wait_for_terminal_job(client: &mut ApiClient, job_id: &str) -> Result<JobView, CliError> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let job = client
            .jobs_get(&GetJobParams {
                job_id: job_id.to_string(),
            })
            .map_err(|error| CliError::new(client_error_message(error)))?;
        if job.status.is_terminal() {
            return Ok(job);
        }
        if Instant::now() >= deadline {
            return Err(CliError::with_code("timed out waiting for job", 1));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn print_delivery_summary(summary: &DeliverySummary) {
    println!("delivery_id={}", summary.delivery_id);
    println!("job_id={}", summary.job_id);
    println!("status={}", delivery_status_name(summary.status));
    println!("target_path={}", summary.target_path);
    println!(
        "processor={}@{}",
        summary.processor.id, summary.processor.version
    );
    println!(
        "item_count={} output_count={} total_bytes={}",
        summary.item_count, summary.output_count, summary.total_bytes
    );
    println!("created_at={}", summary.created_at);
    if let Some(started_at) = &summary.started_at {
        println!("started_at={started_at}");
    }
    if let Some(delivered_at) = &summary.delivered_at {
        println!("delivered_at={delivered_at}");
    }
    if let Some(failed_at) = &summary.failed_at {
        println!("failed_at={failed_at}");
    }
    if let Some(manifest_schema) = &summary.manifest_schema {
        println!("manifest_schema={manifest_schema}");
    }
    if let Some(manifest_sha256) = &summary.manifest_sha256 {
        println!("manifest_sha256={manifest_sha256}");
    }
    if let Some(manifest_size_bytes) = summary.manifest_size_bytes {
        println!("manifest_size_bytes={manifest_size_bytes}");
    }
    if let Some(error) = &summary.error {
        let reason = error
            .details
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or(&error.message);
        println!("error={}:{}", error.code.as_str(), reason);
    }
}

fn cmd_export(
    runtime_dir: &Path,
    json_output: bool,
    command: ExportCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        ExportCommands::Create {
            items,
            target_dir,
            relative_dir,
            spec,
            wait,
            idempotency_key,
        } => {
            let items_value = load_items_value(&items, "items", "items")?;
            let mut params = serde_json::Map::new();
            params.insert("target_dir".to_string(), Value::String(target_dir));
            if let Some(relative_dir) = relative_dir {
                params.insert("relative_dir".to_string(), Value::String(relative_dir));
            }
            if let Some(spec) = spec {
                params.insert("spec".to_string(), load_json_or_file(&spec, "spec")?);
            }
            params.insert("items".to_string(), Value::Array(items_value));
            let result: ExportSubmitResult = client
                .call_with_key(
                    "assets.export",
                    &Value::Object(params),
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if wait {
                let job = wait_for_terminal_job(&mut client, &result.job_id)?;
                if json_output {
                    let value = serde_json::to_value(&job)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    print_job_human(&job);
                }
                if job.status != JobStatus::Succeeded {
                    return Err(CliError::new(format!(
                        "export job failed: {}",
                        result.job_id
                    )));
                }
            } else if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!("job_id={}", result.job_id);
                println!("delivery_id={}", result.delivery_id);
                println!("status={}", result.status.as_str());
                println!("target_path={}", result.target_path);
                println!("items={}", result.items.len());
            }
        }
        ExportCommands::List {
            status,
            limit,
            cursor,
        } => {
            let status = status.as_deref().map(parse_delivery_status).transpose()?;
            let result = client
                .deliveries_list(&DeliveriesListParams {
                    status,
                    limit,
                    cursor,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else if result.deliveries.is_empty() {
                println!("No deliveries");
            } else {
                for delivery in &result.deliveries {
                    let mut line = format!(
                        "{}  {}  {}  target_path={}  items={}  outputs={}  bytes={}  created={}",
                        delivery.delivery_id,
                        delivery.job_id,
                        delivery_status_name(delivery.status),
                        delivery.target_path,
                        delivery.item_count,
                        delivery.output_count,
                        delivery.total_bytes,
                        delivery.created_at
                    );
                    if let Some(sha) = &delivery.manifest_sha256 {
                        line.push_str(&format!("  manifest_sha256={sha}"));
                    }
                    if let Some(error) = &delivery.error {
                        let reason = error
                            .details
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or(&error.message);
                        line.push_str(&format!("  error={}:{}", error.code.as_str(), reason));
                    }
                    println!("{line}");
                }
                if let Some(cursor) = &result.next_cursor {
                    println!("Next cursor: {cursor}");
                }
            }
        }
        ExportCommands::Get {
            delivery_id,
            include_manifest,
        } => {
            let result: DeliveryView = client
                .deliveries_get(&DeliveriesGetParams {
                    delivery_id,
                    include_manifest: include_manifest.then_some(true),
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_delivery_summary(&result.delivery);
                if let Some(manifest_json) = &result.manifest_json {
                    println!("manifest_json={manifest_json}");
                }
            }
        }
    }
    Ok(())
}

fn parse_approval_status_cli(text: &str) -> Result<ApprovalStatus, CliError> {
    match text {
        "pending" => Ok(ApprovalStatus::Pending),
        "approved" => Ok(ApprovalStatus::Approved),
        "denied" => Ok(ApprovalStatus::Denied),
        "expired" => Ok(ApprovalStatus::Expired),
        "revoked" => Ok(ApprovalStatus::Revoked),
        "consumed" => Ok(ApprovalStatus::Consumed),
        other => Err(CliError::with_code(
            format!("invalid approval status `{other}`"),
            2,
        )),
    }
}

fn parse_approval_decision_cli(text: &str) -> Result<ApprovalDecision, CliError> {
    match text {
        "approve" => Ok(ApprovalDecision::Approve),
        "deny" => Ok(ApprovalDecision::Deny),
        other => Err(CliError::with_code(
            format!("invalid approval decision `{other}` (expected approve or deny)"),
            2,
        )),
    }
}

fn parse_bool_cli(text: &str, field: &str) -> Result<bool, CliError> {
    match text {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(CliError::with_code(
            format!("invalid value `{other}` for {field} (expected true or false)"),
            2,
        )),
    }
}

fn print_approval_summary_human(summary: &ApprovalSummary) {
    let session = summary
        .requester
        .session_id
        .as_deref()
        .map(|id| format!(" session={id}"))
        .unwrap_or_default();
    println!(
        "{}  {}  {}  requester={}:{}{}  expires={}  created={}",
        summary.approval_id,
        summary.action,
        summary.status.as_str(),
        summary.requester.kind.as_str(),
        summary.requester.principal_id,
        session,
        summary.expires_at,
        summary.created_at
    );
}

fn print_approval_view_human(view: &ApprovalView) {
    println!("approval_id={}", view.approval_id);
    println!("action={}", view.action);
    println!("status={}", view.status.as_str());
    let session = view
        .requester
        .session_id
        .as_deref()
        .map(|id| format!(" session_id={id}"))
        .unwrap_or_default();
    println!(
        "requester={}:{}{}",
        view.requester.kind.as_str(),
        view.requester.principal_id,
        session
    );
    if let Some(target) = &view.target_session_id {
        println!("target_session_id={target}");
    }
    println!(
        "params={}",
        serde_json::to_string(&view.params).unwrap_or_default()
    );
    println!("payload_digest={}", view.payload_digest);
    println!("preview_digest={}", view.preview_digest);
    println!("created_at={}", view.created_at);
    println!("expires_at={}", view.expires_at);
    if let Some(decided_at) = &view.decided_at {
        println!("decided_at={decided_at}");
    }
    if let Some(decided_by) = &view.decided_by {
        println!(
            "decided_by={}",
            serde_json::to_string(decided_by).unwrap_or_default()
        );
    }
    if let Some(reason) = &view.decision_reason {
        println!("decision_reason={reason}");
    }
    if let Some(executed_at) = &view.executed_at {
        println!("executed_at={executed_at}");
    }
    if let Some(result) = &view.execution_result {
        println!(
            "execution_result={}",
            serde_json::to_string(result).unwrap_or_default()
        );
    }
    if let Some(error) = &view.execution_error {
        println!(
            "execution_error={}",
            client_error_message(ClientError::Api(error.clone()))
        );
    }
    if let Some(revoked_at) = &view.revoked_at {
        println!("revoked_at={revoked_at}");
    }
    if let Some(reason) = &view.revoked_reason {
        println!("revoked_reason={reason}");
    }
}

fn print_approval_policy_human(policy: &ApprovalPolicy) {
    println!("bulk_delete_threshold={}", policy.bulk_delete_threshold);
    println!("approval_ttl_seconds={}", policy.approval_ttl_seconds);
    println!(
        "restricted_field_approval={}",
        policy.restricted_field_approval
    );
    println!("max_pending_per_session={}", policy.max_pending_per_session);
    println!("updated_at={}", policy.updated_at.as_deref().unwrap_or("-"));
}

fn cmd_approval(
    runtime_dir: &Path,
    json_output: bool,
    command: ApprovalCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        ApprovalCommands::Request {
            action,
            params,
            target_session,
            idempotency_key,
        } => {
            let params = load_json_or_file(&params, "params")?;
            let request = ApprovalRequestParams {
                action,
                params,
                target_session_id: target_session,
            };
            let result = client
                .approval_request(&request, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_approval_view_human(&result);
            }
        }
        ApprovalCommands::List {
            status,
            action,
            session,
            limit,
            cursor,
        } => {
            let status = status
                .as_deref()
                .map(parse_approval_status_cli)
                .transpose()?;
            let result = client
                .admin_approval_list(&ApprovalListParams {
                    status,
                    action,
                    session_id: session,
                    limit,
                    cursor,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else if result.approvals.is_empty() {
                println!("No approvals");
            } else {
                for summary in &result.approvals {
                    print_approval_summary_human(summary);
                }
                if let Some(cursor) = &result.next_cursor {
                    println!("Next cursor: {cursor}");
                }
            }
        }
        ApprovalCommands::Get { approval_id } => {
            let view = client
                .admin_approval_get(&ApprovalGetParams { approval_id })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&view)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_approval_view_human(&view);
            }
        }
        ApprovalCommands::Decide {
            approval_id,
            decision,
            reason,
            idempotency_key,
        } => {
            let decision = parse_approval_decision_cli(&decision)?;
            let view = client
                .admin_approval_decide(
                    &ApprovalDecideParams {
                        approval_id,
                        decision,
                        reason,
                    },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&view)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_approval_view_human(&view);
            }
        }
        ApprovalCommands::Execute {
            approval_id,
            idempotency_key,
        } => {
            let result = client
                .admin_approval_execute(
                    &ApprovalExecuteParams { approval_id },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!("approval_id={}", result.approval_id);
                println!("action={}", result.action);
                println!("status={}", result.status.as_str());
                println!("executed_at={}", result.executed_at);
                println!(
                    "result={}",
                    serde_json::to_string(&result.result).unwrap_or_default()
                );
            }
        }
        ApprovalCommands::Revoke {
            approval_id,
            reason,
            idempotency_key,
        } => {
            let view = client
                .admin_approval_revoke(
                    &ApprovalRevokeParams {
                        approval_id,
                        reason,
                    },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&view)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_approval_view_human(&view);
            }
        }
        ApprovalCommands::Policy { command } => match command {
            ApprovalPolicyCommands::Get => {
                let policy = client
                    .admin_approval_policy_get()
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&policy)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    print_approval_policy_human(&policy);
                }
            }
            ApprovalPolicyCommands::Set {
                bulk_delete_threshold,
                approval_ttl_seconds,
                restricted_field_approval,
                max_pending_per_session,
                idempotency_key,
            } => {
                let restricted_field_approval = restricted_field_approval
                    .as_deref()
                    .map(|text| parse_bool_cli(text, "restricted_field_approval"))
                    .transpose()?;
                let params = ApprovalPolicySetParams {
                    bulk_delete_threshold,
                    approval_ttl_seconds,
                    restricted_field_approval,
                    max_pending_per_session,
                };
                let policy = client
                    .admin_approval_policy_set(&params, idempotency_key.as_deref())
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                if json_output {
                    let value = serde_json::to_value(&policy)
                        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                    print_json(&value)?;
                } else {
                    print_approval_policy_human(&policy);
                }
            }
        },
    }
    Ok(())
}

fn print_backup_info_human(info: &BackupInfo) {
    println!("backup_id={}", info.backup_id);
    println!("path={}", info.path);
    println!("created_at={}", info.created_at);
    println!("library_id={}", info.library_id);
    println!("library_schema_version={}", info.library_schema_version);
    println!("snapshot_sha256={}", info.snapshot_sha256);
    println!("catalog_sha256={}", info.catalog_sha256);
    println!("library_meta_sha256={}", info.library_meta_sha256);
    println!("blob_count={}", info.blob_count);
    println!("blob_bytes={}", info.blob_bytes);
}

fn print_backup_verify_human(result: &BackupVerifyResult) {
    println!("valid={}", result.valid);
    if let Some(backup_id) = &result.backup_id {
        println!("backup_id={backup_id}");
    }
    if let Some(library_id) = &result.library_id {
        println!("library_id={library_id}");
    }
    if let Some(schema) = result.library_schema_version {
        println!("library_schema_version={schema}");
    }
    if let Some(sha) = &result.snapshot_sha256 {
        println!("snapshot_sha256={sha}");
    }
    if let Some(count) = result.blob_count {
        println!("blob_count={count}");
    }
    for issue in &result.issues {
        match &issue.detail {
            Some(detail) => println!("issue code={} detail={detail}", issue.code),
            None => println!("issue code={}", issue.code),
        }
    }
}

fn print_restore_result_human(result: &RestoreResult) {
    println!("library_id={}", result.library_id);
    println!("library_path={}", result.library_path);
    println!("library_schema_version={}", result.library_schema_version);
    println!("backup_id={}", result.backup_id);
    println!("snapshot_sha256={}", result.snapshot_sha256);
    println!("blobs_verified={}", result.blobs_verified);
    println!("sessions_revoked={}", result.sessions_revoked);
    println!("derived_cleared={}", result.derived_cleared);
    println!("rebuild_required={}", result.rebuild_required);
    println!(
        "requires_session_reissue={}",
        result.requires_session_reissue
    );
    for warning in &result.warnings {
        println!("warning={warning}");
    }
}

fn cmd_backup(
    runtime_dir: &Path,
    json_output: bool,
    command: BackupCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        BackupCommands::Create {
            destination,
            idempotency_key,
        } => {
            let result = client
                .admin_backup_create(
                    &BackupCreateParams { destination },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_backup_info_human(&result);
            }
        }
        BackupCommands::Verify { path } => {
            let result = client
                .admin_backup_verify(&BackupVerifyParams { path })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_backup_verify_human(&result);
            }
            if !result.valid {
                return Err(CliError::new(format!(
                    "backup verification failed: {} issue(s)",
                    result.issues.len()
                )));
            }
        }
        BackupCommands::Restore {
            backup_path,
            target_path,
            expected_snapshot_sha256,
            idempotency_key,
        } => {
            let result = client
                .admin_backup_restore(
                    &BackupRestoreParams {
                        backup_path,
                        target_path,
                        expected_snapshot_sha256,
                    },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_restore_result_human(&result);
            }
        }
    }
    Ok(())
}

fn cmd_capabilities(runtime_dir: &Path, json_output: bool) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let capabilities = client
        .session_capabilities()
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&capabilities)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
        return Ok(());
    }
    let tier = capabilities
        .effective_tier
        .map(capability_tier_name)
        .unwrap_or("admin");
    println!("Admin channel: {}", capabilities.is_admin);
    println!(
        "Principal: {}:{}",
        serde_json::to_value(capabilities.principal.kind)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default(),
        capabilities.principal.id
    );
    println!("Effective tier: {tier}");
    println!("Library: {}", capabilities.library_id);
    if let Some(session) = &capabilities.session {
        println!(
            "Session: {} status={} expires={}",
            session.session_id,
            session_status_name(session.status),
            session_expiry_text(session)
        );
    }
    println!(
        "Job scope: view={} cancel={}",
        serde_json::to_value(capabilities.job_scope.view)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default(),
        serde_json::to_value(capabilities.job_scope.cancel)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default()
    );
    println!(
        "Candidate sets: max_sets={} capacity={}..{} default_capacity={} ttl_seconds={}..{} default_ttl_seconds={}",
        capabilities.candidate_sets.max_sets,
        capabilities.candidate_sets.min_capacity,
        capabilities.candidate_sets.max_capacity,
        capabilities.candidate_sets.default_capacity,
        capabilities.candidate_sets.min_ttl_seconds,
        capabilities.candidate_sets.max_ttl_seconds,
        capabilities.candidate_sets.default_ttl_seconds
    );
    println!("Allowed methods: {}", capabilities.allowed_methods.len());
    Ok(())
}

fn parse_candidate_update_mode(text: &str) -> Result<CandidateUpdateMode, CliError> {
    match text {
        "replace" => Ok(CandidateUpdateMode::Replace),
        "append" => Ok(CandidateUpdateMode::Append),
        other => Err(CliError::with_code(
            format!("invalid mode `{other}` (expected replace or append)"),
            2,
        )),
    }
}

fn parse_candidate_items(raw: &str) -> Result<Vec<CandidateRefInput>, CliError> {
    let values = load_items_value(raw, "items", "items")?;
    values
        .into_iter()
        .map(|value| {
            serde_json::from_value::<CandidateRefInput>(value)
                .map_err(|error| CliError::new(format!("invalid candidate item: {error}")))
        })
        .collect()
}

fn print_candidate_item_line(item: &CandidateItemView) {
    let mut line = format!(
        "[{}] {} version={} item_id={} state={} available={} captured_revision={}",
        item.index,
        item.asset_id,
        item.version_id,
        item.item_id,
        item.state.as_str(),
        item.available,
        item.metadata_revision
    );
    if let Some(sequence_name) = &item.sequence_name {
        line.push_str(&format!(" sequence={sequence_name}"));
    }
    if let Some(frame_key) = &item.frame_key {
        line.push_str(&format!(" frame_key={frame_key}"));
    }
    if let Some(state_reason) = &item.state_reason {
        line.push_str(&format!(" reason={state_reason}"));
    }
    if let Some(current_version_id) = &item.current_version_id {
        line.push_str(&format!(" current_version={current_version_id}"));
    }
    if let Some(hint) = &item.hint {
        line.push_str(&format!(" hint={hint}"));
    }
    println!("{line}");
}

fn print_candidate_set_human(view: &CandidateSetView) {
    println!(
        "Candidate set: {} (name={})",
        view.candidate_set_id,
        view.name.as_deref().unwrap_or("-")
    );
    println!(
        "Owner: {} session={}",
        view.owner_kind.as_str(),
        view.owner_session_id.as_deref().unwrap_or("-")
    );
    println!(
        "Revision: {} Capacity: {} Count: {} (valid={}, invalid={})",
        view.revision, view.capacity, view.count, view.valid_count, view.invalid_count
    );
    println!(
        "Created: {} Updated: {} Expires: {}",
        view.created_at, view.updated_at, view.expires_at
    );
    for item in &view.items {
        print_candidate_item_line(item);
    }
}

fn print_candidate_summary_human(set: &CandidateSetSummary) {
    println!(
        "{}  name={} owner={} session={} revision={} capacity={} count={} (valid={}, invalid={}) expires={}",
        set.candidate_set_id,
        set.name.as_deref().unwrap_or("-"),
        set.owner_kind.as_str(),
        set.owner_session_id.as_deref().unwrap_or("-"),
        set.revision,
        set.capacity,
        set.count,
        set.valid_count,
        set.invalid_count,
        set.expires_at
    );
}

fn print_candidate_preview_human(result: &CandidatesPreviewResult) {
    println!(
        "Candidate item: set={} index={} item={}",
        result.candidate_set_id, result.index, result.item_id
    );
    println!(
        "Asset: {}  Version (captured): {}",
        result.asset_id, result.version_id
    );
    println!("State: {}", result.state.as_str());
    if let Some(sequence_name) = &result.sequence_name {
        println!("Sequence: {sequence_name}");
    }
    if let Some(frame_key) = &result.frame_key {
        println!("Frame key: {frame_key}");
    }
    if let Some(state_reason) = &result.state_reason {
        println!("State reason: {state_reason}");
    }
    if let Some(current_version_id) = &result.current_version_id {
        println!("Current version: {current_version_id}");
    }
    if let Some(hint) = &result.hint {
        println!("Hint: {hint}");
    }
}

fn print_candidate_update_metadata_human(result: &CandidateUpdateMetadataResult) {
    println!(
        "Status: {} (dry_run={}, atomic={}, success={}, failure={})",
        result.status.as_str(),
        result.dry_run,
        result.atomic,
        result.success_count,
        result.failure_count
    );
    for item in &result.items {
        if item.ok {
            let detail = serde_json::json!({
                "status": item.status,
                "applied": item.applied,
                "changed_fields": item.changed_fields,
                "skipped_fields": item.skipped_fields,
                "metadata_revision": item.metadata_revision,
            });
            println!(
                "[{}] {} ok {}",
                item.index,
                item.asset_id,
                serde_json::to_string(&detail).unwrap_or_default()
            );
        } else {
            let error = item
                .error
                .as_ref()
                .map(|error| client_error_message(ClientError::Api(error.clone())))
                .unwrap_or_else(|| "internal: error".to_string());
            println!("[{}] {} failed {}", item.index, item.asset_id, error);
        }
    }
}

fn cmd_candidate(
    runtime_dir: &Path,
    json_output: bool,
    command: CandidateCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        CandidateCommands::Create {
            items,
            name,
            ttl_seconds,
            capacity,
            idempotency_key,
        } => {
            let params = CandidatesCreateParams {
                name,
                capacity,
                ttl_seconds,
                items: Some(parse_candidate_items(&items)?),
            };
            let view = client
                .candidates_create(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&view)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_candidate_set_human(&view);
            }
        }
        CandidateCommands::Get { candidate_set_id } => {
            let view = client
                .candidates_get(&CandidatesGetParams {
                    candidate_set_id,
                    include_assets: None,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&view)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_candidate_set_human(&view);
            }
        }
        CandidateCommands::Update {
            candidate_set_id,
            expected_revision,
            items,
            mode,
            idempotency_key,
        } => {
            let params = CandidatesUpdateParams {
                candidate_set_id,
                expected_revision: Some(expected_revision),
                name: None,
                capacity: None,
                ttl_seconds: None,
                mode: Some(parse_candidate_update_mode(&mode)?),
                items: Some(parse_candidate_items(&items)?),
            };
            let view = client
                .candidates_update(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&view)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_candidate_set_human(&view);
            }
        }
        CandidateCommands::Delete {
            candidate_set_id,
            idempotency_key,
        } => {
            let result = client
                .candidates_delete(
                    &shiori_api::CandidatesDeleteParams { candidate_set_id },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!(
                    "Candidate set {} deleted={}",
                    result.candidate_set_id, result.deleted
                );
            }
        }
        CandidateCommands::List { limit } => {
            let result: CandidateSetListResult = client
                .candidates_list(&CandidatesListParams {
                    include_assets: None,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            let result = if let Some(limit) = limit {
                CandidateSetListResult {
                    sets: result.sets.into_iter().take(limit as usize).collect(),
                }
            } else {
                result
            };
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else if result.sets.is_empty() {
                println!("No candidate sets");
            } else {
                for set in &result.sets {
                    print_candidate_summary_human(set);
                }
            }
        }
        CandidateCommands::Preview {
            candidate_set_id,
            index,
            kind,
            sequence,
            frame_key,
            background,
            columns,
            output,
        } => {
            let kind = parse_preview_kind(&kind)?;
            let background = match background.as_deref() {
                Some(text) => Some(parse_preview_background(text)?),
                None => None,
            };
            let result = client
                .candidates_preview(&CandidatesPreviewParams {
                    candidate_set_id,
                    index,
                    kind,
                    sequence,
                    frame_key,
                    background,
                    columns,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if let Some(output) = &output {
                let read = client
                    .previews_read(&PreviewReadParams {
                        preview_id: result.preview.preview_id.clone(),
                    })
                    .map_err(|error| CliError::new(client_error_message(error)))?;
                let bytes = decode_base64_std(&read.data_base64)?;
                write_local_file(output, &bytes)?;
            }
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_candidate_preview_human(&result);
                preview_manifest_human(&result.preview);
                if let Some(output) = &output {
                    println!("Wrote PNG to {}", output.display());
                }
            }
        }
        CandidateCommands::WriteMetadata {
            candidate_set_id,
            items,
            dry_run,
            atomic,
            approval_id,
            idempotency_key,
        } => {
            let values = load_items_value(&items, "items", "items")?;
            let items = values
                .into_iter()
                .map(|value| {
                    serde_json::from_value::<CandidateUpdateMetadataItem>(value).map_err(|error| {
                        CliError::new(format!("invalid candidate metadata item: {error}"))
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            let result = client
                .candidates_update_metadata(
                    &CandidatesUpdateMetadataParams {
                        candidate_set_id,
                        dry_run: Some(dry_run),
                        atomic: Some(atomic),
                        approval_id,
                        items,
                    },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_candidate_update_metadata_human(&result);
            }
        }
    }
    Ok(())
}

struct FindSimilarArgs {
    reference: String,
    granularity: String,
    limit: Option<u32>,
    filters: Option<String>,
    preview_kind: Option<String>,
    preview_background: Option<String>,
    preview_columns: Option<u32>,
    preview_inline: bool,
    include_same_asset: bool,
    include_identical_sources: bool,
    cursor: Option<String>,
}

fn cmd_find_similar(
    runtime_dir: &Path,
    json_output: bool,
    args: FindSimilarArgs,
) -> Result<(), CliError> {
    let granularity = match args.granularity.as_str() {
        "asset" => FindSimilarGranularity::Asset,
        "frame" => FindSimilarGranularity::Frame,
        other => {
            return Err(CliError::with_code(
                format!("invalid granularity `{other}` (expected asset or frame)"),
                2,
            ));
        }
    };
    let reference_value = load_json_or_file(&args.reference, "reference")?;
    let reference: FindSimilarReference = serde_json::from_value(reference_value)
        .map_err(|error| CliError::new(format!("invalid reference: {error}")))?;
    let filters = match args.filters {
        Some(raw) => {
            let value = load_json_or_file(&raw, "filters")?;
            Some(
                serde_json::from_value::<SearchFilters>(value)
                    .map_err(|error| CliError::new(format!("invalid filters: {error}")))?,
            )
        }
        None => None,
    };
    let preview = match args.preview_kind {
        Some(kind) => {
            let kind = parse_preview_kind(&kind)?;
            let background = match args.preview_background.as_deref() {
                Some(text) => Some(parse_preview_background(text)?),
                None => None,
            };
            Some(SearchPreviewRequest {
                kind,
                background,
                inline: args.preview_inline.then_some(true),
                columns: args.preview_columns,
            })
        }
        None => None,
    };
    let params = FindSimilarParams {
        reference,
        granularity: Some(granularity),
        limit: args.limit,
        filters,
        preview,
        exclude_same_asset: args.include_same_asset.then_some(false),
        include_identical_sources: args.include_identical_sources.then_some(true),
        cursor: args.cursor,
    };
    let mut client = admin_client(runtime_dir)?;
    let result = client
        .assets_find_similar(&params)
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
        return Ok(());
    }
    print_find_similar_human(&result);
    Ok(())
}

fn print_find_similar_human(result: &FindSimilarResult) {
    let mut reference = format!(
        "Reference: {} @ {} frames=[{}]",
        result.reference.asset_id,
        result.reference.version_id,
        result.reference.frames.join(",")
    );
    if let Some(frame_key) = &result.reference.frame_key {
        reference.push_str(&format!(" frame_key={frame_key}"));
    }
    if let Some(sequence) = &result.reference.sequence {
        reference.push_str(&format!(" sequence={sequence}"));
    }
    if let Some(track_id) = &result.reference.track_id {
        reference.push_str(&format!(" track_id={track_id}"));
    }
    if let Some(time_ms) = result.reference.time_ms {
        reference.push_str(&format!(" time_ms={time_ms}"));
    }
    if let Some(start_ms) = result.reference.start_ms {
        reference.push_str(&format!(" start_ms={start_ms}"));
    }
    if let Some(end_ms) = result.reference.end_ms {
        reference.push_str(&format!(" end_ms={end_ms}"));
    }
    if let Some(candidate_set_id) = &result.reference.candidate_set_id {
        reference.push_str(&format!(" candidate_set_id={candidate_set_id}"));
    }
    if let Some(candidate_index) = result.reference.candidate_index {
        reference.push_str(&format!(" candidate_index={candidate_index}"));
    }
    if let Some(candidate_state) = result.reference.candidate_state {
        reference.push_str(&format!(" candidate_state={}", candidate_state.as_str()));
    }
    if let Some(hint) = &result.reference.hint {
        reference.push_str(&format!(" hint={hint}"));
    }
    println!("{reference}");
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
    for (index, card) in result.items.iter().enumerate() {
        let mut identity = format!("{} @ {}", card.asset_id, card.version_id);
        if let Some(frame_key) = &card.frame_key {
            identity.push_str(&format!(" frame={frame_key}"));
        }
        if let Some(sequence) = &card.sequence {
            identity.push_str(&format!(" sequence={sequence}"));
        }
        println!("[{:>2}] {identity}", index + 1);
        println!("     asset_class: {}", asset_class_name(card.asset_class));
        if let Some(title) = &card.title {
            println!("     title: {title}");
        }
        if let Some(reference) = &card.similar_reference {
            println!(
                "     similar_reference: {} @ {} frame={} similarity={}",
                reference.reference_asset_id,
                reference.reference_version_id,
                reference.reference_frame_key.as_deref().unwrap_or("-"),
                reference.similarity
            );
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
        if let Some(timed) = &card.timed_match {
            println!("     {}", timed_match_text("timed_match", timed));
        }
        for (index, timed) in card.timed_matches.iter().enumerate() {
            println!(
                "     {}",
                timed_match_text(&format!("timed_matches[{index}]"), timed)
            );
        }
    }
    for suggestion in &result.suggestions {
        println!("Suggestion: {suggestion}");
    }
    if let Some(cursor) = &result.next_cursor {
        println!("Next cursor: {cursor}");
    }
}

fn print_job_cancel_human(result: &JobCancelResult) {
    println!("Job: {}", result.job_id);
    println!("Kind: {}", result.kind.as_str());
    println!("Cancel outcome: {}", result.cancel_outcome.as_str());
    println!(
        "Status: {} (previous {}, cancelled={})",
        result.status.as_str(),
        result.previous_status.as_str(),
        result.cancelled
    );
    if let Some(reason) = &result.reason {
        println!("Reason: {reason}");
    }
    println!("Message: {}", result.message);
    if result.published_outputs.is_empty() {
        println!("Published outputs: none");
    } else {
        println!("Published outputs: {}", result.published_outputs.len());
        for (index, output) in result.published_outputs.iter().enumerate() {
            println!(
                "  [{}] kind={} id={} status={} summary={}",
                index, output.kind, output.id, output.status, output.summary
            );
        }
    }
}

fn cmd_job_cancel(
    runtime_dir: &Path,
    json_output: bool,
    job_id: String,
    reason: Option<String>,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    let result = client
        .jobs_cancel(&CancelJobParams { job_id, reason })
        .map_err(|error| CliError::new(client_error_message(error)))?;
    if json_output {
        let value = serde_json::to_value(&result)
            .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
        print_json(&value)?;
    } else {
        print_job_cancel_human(&result);
    }
    Ok(())
}

fn json_enum_text<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string())
}

fn parse_rights_fields(values: &[String]) -> Result<Option<Vec<RightsField>>, CliError> {
    if values.is_empty() {
        return Ok(None);
    }
    let mut fields = Vec::new();
    for value in values {
        let text = value.trim();
        if text.is_empty() {
            continue;
        }
        let Some(field) = RightsField::parse_text(text) else {
            return Err(CliError::with_code(
                format!(
                    "invalid rights field `{text}` (expected source_credential, license_scope, valid_from, valid_until, responsible_party, review_status or note)"
                ),
                2,
            ));
        };
        fields.push(field);
    }
    Ok(Some(fields))
}

fn rights_value_text(value: &shiori_api::RightsFieldValue) -> String {
    if !value.known {
        return "unknown".to_string();
    }
    match value.value.as_deref() {
        Some(text) if !text.is_empty() => format!("known value={text}"),
        _ => "known value=-".to_string(),
    }
}

fn rights_source_text(source: &RightsSource) -> String {
    let mut parts = vec![format!("kind={}", json_enum_text(&source.kind))];
    if let Some(kind) = &source.principal_kind {
        parts.push(format!("principal_kind={}", json_enum_text(kind)));
    }
    if let Some(id) = &source.principal_id {
        parts.push(format!("principal_id={id}"));
    }
    if let Some(session_id) = &source.session_id {
        parts.push(format!("session_id={session_id}"));
    }
    if let Some(adapter) = &source.adapter {
        parts.push(format!("adapter={adapter}"));
    }
    parts.push(format!("written_at={}", source.written_at));
    if let Some(reason) = &source.reason {
        parts.push(format!("reason={reason}"));
    }
    if let Some(policy) = &source.policy {
        parts.push(format!("policy={policy}"));
    }
    if let Some(batch_id) = &source.batch_id {
        parts.push(format!("batch_id={batch_id}"));
    }
    parts.join(" ")
}

fn print_rights_history_entry(entry: &RightsHistoryEntry) {
    println!(
        "  revision {} at {} source=[{}] changes={}",
        entry.revision,
        entry.at,
        rights_source_text(&entry.source),
        entry.changes.len()
    );
    for change in &entry.changes {
        println!(
            "    {}: {} -> {}",
            change.field,
            rights_value_text(&change.before),
            rights_value_text(&change.after)
        );
    }
}

fn print_rights_view_human(view: &RightsView) {
    println!("Asset: {}", view.asset_id);
    println!("Revision: {}", view.revision);
    println!("Status: {}", view.status.as_str());
    let mut field_lines = Vec::new();
    for field in RightsField::ALL {
        let name = field.as_str();
        if let Some(value) = view.fields.get(name) {
            field_lines.push(format!("  {name}: {}", rights_value_text(value)));
        }
    }
    if field_lines.is_empty() {
        println!("Fields: none readable");
    } else {
        println!("Fields: {}", field_lines.len());
        for line in field_lines {
            println!("{line}");
        }
    }
    if view.field_sources.is_empty() {
        println!("Field sources: none");
    } else {
        println!("Field sources: {}", view.field_sources.len());
        for field in RightsField::ALL {
            if let Some(source) = view.field_sources.get(field.as_str()) {
                println!("  {}: {}", field.as_str(), rights_source_text(source));
            }
        }
    }
    match &view.history {
        None => println!("History: not requested"),
        Some(history) if history.is_empty() => println!("History: none"),
        Some(history) => {
            println!("History: {}", history.len());
            for entry in history {
                print_rights_history_entry(entry);
            }
        }
    }
}

fn parse_rights_updates(raw: &str) -> Result<BTreeMap<String, RightsFieldUpdate>, CliError> {
    let value = load_json_or_file(raw, "updates")?;
    let Some(object) = value.as_object() else {
        return Err(CliError::with_code(
            "updates must be a JSON object mapping rights fields to {known, value?}",
            2,
        ));
    };
    let map_value = if object.len() == 1
        && let Some(inner) = object.get("updates")
        && inner.is_object()
    {
        inner.clone()
    } else {
        value
    };
    serde_json::from_value::<BTreeMap<String, RightsFieldUpdate>>(map_value)
        .map_err(|error| CliError::with_code(format!("invalid rights updates: {error}"), 2))
}

fn cmd_rights(
    runtime_dir: &Path,
    json_output: bool,
    command: RightsCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        RightsCommands::Get {
            asset_id,
            fields,
            include_history,
        } => {
            let fields = parse_rights_fields(&fields)?;
            let view = client
                .assets_rights_get(&RightsGetParams {
                    asset_id,
                    fields,
                    include_history: Some(include_history),
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&view)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_rights_view_human(&view);
            }
        }
        RightsCommands::Revise {
            asset_id,
            expected_revision,
            updates,
            reason,
            idempotency_key,
        } => {
            let updates = parse_rights_updates(&updates)?;
            let view = client
                .admin_rights_revise(
                    &AdminRightsReviseParams {
                        asset_id,
                        expected_revision,
                        updates,
                        reason,
                    },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&view)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_rights_view_human(&view);
            }
        }
        RightsCommands::Backfill {
            items,
            dry_run,
            atomic,
            batch_id,
            idempotency_key,
        } => {
            let items = load_items_value(&items, "items", "items")?
                .into_iter()
                .map(|value| {
                    serde_json::from_value::<AdminRightsBackfillItem>(value).map_err(|error| {
                        CliError::with_code(format!("invalid rights backfill item: {error}"), 2)
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            let result = client
                .admin_rights_backfill(
                    &AdminRightsBackfillParams {
                        dry_run: Some(dry_run),
                        atomic: Some(atomic),
                        batch_id,
                        items,
                    },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_rights_backfill_human(&result);
            }
        }
        RightsCommands::Revert {
            asset_id,
            expected_revision,
            to_revision,
            fields,
            reason,
            idempotency_key,
        } => {
            let fields = parse_rights_fields(&fields)?;
            let view = client
                .admin_rights_revert(
                    &AdminRightsRevertParams {
                        asset_id,
                        expected_revision,
                        to_revision,
                        fields,
                        reason,
                    },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&view)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_rights_view_human(&view);
            }
        }
    }
    Ok(())
}

fn print_rights_backfill_human(result: &AdminRightsBackfillResult) {
    println!(
        "Backfill batch {} dry_run={} atomic={} status={} success={} failure={}",
        result.batch_id,
        result.dry_run,
        result.atomic,
        json_enum_text(&result.status),
        result.success_count,
        result.failure_count
    );
    for item in &result.items {
        println!(
            "  {} ok={} applied={} status={} revision={} changed=[{}] skipped=[{}]",
            item.asset_id,
            item.ok,
            item.applied,
            json_enum_text(&item.status),
            item.revision
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_string()),
            item.changed_fields.join(","),
            item.skipped_fields.join(",")
        );
        if let Some(error) = &item.error {
            println!("    error={}: {}", error.code, error.message);
        }
    }
}

fn print_access_rule_human(rule: &AccessRuleView) {
    println!("Rule: {}", rule.rule_id);
    println!(
        "  principal: {}:{}",
        json_enum_text(&rule.principal_kind),
        rule.principal_id
    );
    println!(
        "  effect: {}  resource_scope: {}  placement_prefix: {}  asset_ids: [{}]",
        json_enum_text(&rule.effect),
        json_enum_text(&rule.resource_scope),
        rule.placement_prefix.as_deref().unwrap_or("-"),
        rule.asset_ids.join(",")
    );
    println!(
        "  field_scope: {}  fields: [{}]  collection_scope: {}  collection_ids: [{}]",
        json_enum_text(&rule.field_scope),
        rule.fields.join(","),
        json_enum_text(&rule.collection_scope),
        rule.collection_ids.join(",")
    );
    println!(
        "  revision: {}  created_at: {}  updated_at: {}  updated_by: {}:{}",
        rule.revision,
        rule.created_at,
        rule.updated_at,
        json_enum_text(&rule.updated_by.kind),
        rule.updated_by.principal_id.as_deref().unwrap_or("-")
    );
}

fn print_search_service_status(status: &SearchServiceStatus) {
    println!("enabled={}", status.enabled);
    println!("endpoint={}", status.endpoint.as_deref().unwrap_or("none"));
    println!("snapshot_path={}", status.snapshot_path);
    println!("snapshot_exists={}", status.snapshot_exists);
    println!("snapshot_valid={}", status.snapshot_valid);
    println!(
        "snapshot_library_id={}",
        status.snapshot_library_id.as_deref().unwrap_or("none")
    );
    println!(
        "snapshot_index_generation={}",
        status
            .snapshot_index_generation
            .map(|value| value.to_string())
            .unwrap_or_else(|| "none".to_string())
    );
    println!(
        "snapshot_generated_at={}",
        status.snapshot_generated_at.as_deref().unwrap_or("none")
    );
    println!(
        "snapshot_sha256={}",
        status.snapshot_sha256.as_deref().unwrap_or("none")
    );
    println!("snapshot_document_count={}", status.snapshot_document_count);
    println!(
        "current_index_generation={}",
        status.current_index_generation
    );
    println!("snapshot_in_sync={}", status.snapshot_in_sync);
}

fn print_search_service_sync(result: &SearchServiceSyncResult) {
    println!("library_id={}", result.library_id);
    println!("index_generation={}", result.index_generation);
    println!("document_count={}", result.document_count);
    println!("snapshot_sha256={}", result.snapshot_sha256);
    println!("generated_at={}", result.generated_at);
    println!("snapshot_path={}", result.snapshot_path);
}

fn cmd_search_service(
    runtime_dir: &Path,
    json_output: bool,
    command: SearchServiceCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        SearchServiceCommands::Get => {
            let status = client
                .admin_search_service_get()
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&status)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_search_service_status(&status);
            }
        }
        SearchServiceCommands::Set {
            enabled,
            endpoint,
            idempotency_key,
        } => {
            let result = client
                .admin_search_service_set(
                    &SearchServiceSetParams { enabled, endpoint },
                    idempotency_key.as_deref(),
                )
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!("enabled={}", result.enabled);
                println!("endpoint={}", result.endpoint.as_deref().unwrap_or("none"));
                println!("changed={}", result.changed);
            }
        }
        SearchServiceCommands::Sync { idempotency_key } => {
            let result = client
                .admin_search_service_sync(idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_search_service_sync(&result);
            }
        }
    }
    Ok(())
}

fn cmd_access_rule(
    runtime_dir: &Path,
    json_output: bool,
    command: AccessRuleCommands,
) -> Result<(), CliError> {
    let mut client = admin_client(runtime_dir)?;
    match command {
        AccessRuleCommands::List {
            principal_kind,
            principal_id,
            limit,
        } => {
            let principal_kind = principal_kind
                .as_deref()
                .map(parse_principal_kind)
                .transpose()?;
            let mut result: AccessRuleListResult = client
                .admin_access_rule_list(&AccessRuleListParams {
                    principal_kind,
                    principal_id,
                })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if let Some(limit) = limit {
                result.rules.truncate(limit);
            }
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else if result.rules.is_empty() {
                println!(
                    "No access rules (access_generation={})",
                    result.access_generation
                );
            } else {
                for rule in &result.rules {
                    print_access_rule_human(rule);
                }
                println!("access_generation={}", result.access_generation);
            }
        }
        AccessRuleCommands::Get { rule_id } => {
            let rule = client
                .admin_access_rule_get(&AccessRuleGetParams { rule_id })
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&rule)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                print_access_rule_human(&rule);
            }
        }
        AccessRuleCommands::Set {
            rule,
            expected_revision,
            idempotency_key,
        } => {
            let mut value = load_json_or_file(&rule, "rule")?;
            let Some(object) = value.as_object_mut() else {
                return Err(CliError::with_code("rule must be a JSON object", 2));
            };
            if let Some(expected_revision) = expected_revision {
                object.insert(
                    "expected_revision".to_string(),
                    Value::from(expected_revision),
                );
            }
            let params = serde_json::from_value::<AccessRuleSetParams>(value)
                .map_err(|error| CliError::with_code(format!("invalid access rule: {error}"), 2))?;
            let result: AccessRuleSetResult = client
                .admin_access_rule_set(&params, idempotency_key.as_deref())
                .map_err(|error| CliError::new(client_error_message(error)))?;
            if json_output {
                let value = serde_json::to_value(&result)
                    .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
                print_json(&value)?;
            } else {
                println!(
                    "Rule {} {} (access_generation={}, index_generation={})",
                    result.rule.rule_id,
                    if result.created { "created" } else { "updated" },
                    result.access_generation,
                    result.index_generation
                );
                print_access_rule_human(&result.rule);
            }
        }
        AccessRuleCommands::Delete {
            rule_id,
            expected_revision,
            idempotency_key,
        } => {
            let result: AccessRuleDeleteResult = client
                .admin_access_rule_delete(
                    &AccessRuleDeleteParams {
                        rule_id,
                        expected_revision,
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
                    "Rule {} deleted (access_generation={}, index_generation={})",
                    result.rule_id, result.access_generation, result.index_generation
                );
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Hub (multi-library coordinator) commands
// ---------------------------------------------------------------------------

fn hub_error_message(error: &shiori_hub::HubError) -> String {
    let mut message = format!("{}: {}", error.code, error.message);
    if error
        .details
        .get("reason")
        .and_then(Value::as_str)
        .is_some()
        || error
            .details
            .get("library_alias")
            .and_then(Value::as_str)
            .is_some()
    {
        message.push_str(&format!(" ({})", error.details));
    }
    message
}

fn hub_print_json<T: serde::Serialize>(value: &T) -> Result<(), CliError> {
    let value = serde_json::to_value(value)
        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
    print_json(&value)
}

fn parse_hub_filters(
    filters: &Option<String>,
    filters_file: &Option<PathBuf>,
) -> Result<SearchFilters, CliError> {
    let value = if let Some(path) = filters_file {
        let bytes = fs::read(path).map_err(|error| {
            CliError::new(format!(
                "failed to read filters {}: {error}",
                path.display()
            ))
        })?;
        serde_json::from_slice::<Value>(&bytes)
            .map_err(|error| CliError::new(format!("filters file is not valid JSON: {error}")))?
    } else if let Some(raw) = filters {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(CliError::new("filters must not be empty"));
        }
        if trimmed.starts_with('{') {
            serde_json::from_str::<Value>(trimmed)
                .map_err(|error| CliError::new(format!("filters are not valid JSON: {error}")))?
        } else {
            load_json_or_file(trimmed, "filters")?
        }
    } else {
        return Ok(SearchFilters::default());
    };
    if !value.is_object() {
        return Err(CliError::new("filters must be a JSON object"));
    }
    serde_json::from_value::<SearchFilters>(value)
        .map_err(|error| CliError::new(format!("invalid filters: {error}")))
}

fn parse_hub_file_role(text: &str) -> Result<shiori_api::FileRole, CliError> {
    match text {
        "primary" => Ok(shiori_api::FileRole::Primary),
        "attachment" => Ok(shiori_api::FileRole::Attachment),
        "atlas_metadata" => Ok(shiori_api::FileRole::AtlasMetadata),
        "texture" => Ok(shiori_api::FileRole::Texture),
        "skeleton" => Ok(shiori_api::FileRole::Skeleton),
        "other" => Ok(shiori_api::FileRole::Other),
        "manifest" => Ok(shiori_api::FileRole::Manifest),
        "subtitle" => Ok(shiori_api::FileRole::Subtitle),
        "model" => Ok(shiori_api::FileRole::Model),
        "material" => Ok(shiori_api::FileRole::Material),
        "animation" => Ok(shiori_api::FileRole::Animation),
        "motion" => Ok(shiori_api::FileRole::Motion),
        "expression" => Ok(shiori_api::FileRole::Expression),
        other => Err(CliError::with_code(
            format!("invalid file role `{other}`"),
            2,
        )),
    }
}

fn cmd_hub(
    hub_dir: &Path,
    json_output: bool,
    tenant: &str,
    command: HubCommands,
) -> Result<(), CliError> {
    shiori_hub::tenant::validate_tenant_id(tenant)
        .map_err(|error| CliError::with_code(hub_error_message(&error), 2))?;
    let hub = Hub::with_tenant(hub_dir, tenant);
    match command {
        HubCommands::Library { command } => match command {
            HubLibraryCommands::Add {
                alias,
                library,
                runtime_dir,
                name,
                weight,
                data_address,
                admin_address,
                admin_token_env,
                admin_token_file,
            } => {
                let transport = LibraryTransportOptions {
                    data_address,
                    admin_address,
                    admin_token_env,
                    admin_token_file: admin_token_file
                        .map(|path| path.to_string_lossy().into_owned()),
                };
                let result = hub
                    .library_add_with_options(
                        &alias,
                        &library.to_string_lossy(),
                        &runtime_dir.to_string_lossy(),
                        name,
                        weight,
                        &transport,
                    )
                    .map_err(|error| CliError::new(hub_error_message(&error)))?;
                if json_output {
                    hub_print_json(&result)?;
                } else {
                    println!(
                        "Library {} ({}) registered at {} for tenant {}",
                        result.library.alias,
                        result.library.library_id,
                        result.library.library_dir,
                        result.library.tenant_id
                    );
                }
            }
            HubLibraryCommands::List => {
                let result = hub
                    .library_list()
                    .map_err(|error| CliError::new(hub_error_message(&error)))?;
                if json_output {
                    hub_print_json(&result)?;
                } else {
                    if result.libraries.is_empty() {
                        println!("No libraries registered");
                    }
                    for library in &result.libraries {
                        println!(
                            "{}  {}  library={} runtime={} weight={}",
                            library.alias,
                            library.library_id,
                            library.library_dir,
                            library.runtime_dir,
                            library.weight
                        );
                    }
                }
            }
            HubLibraryCommands::Remove { alias } => {
                let result = hub
                    .library_remove(&alias)
                    .map_err(|error| CliError::new(hub_error_message(&error)))?;
                if json_output {
                    hub_print_json(&result)?;
                } else {
                    println!("Removed library {}", result.alias);
                }
            }
            HubLibraryCommands::Probe { alias } => {
                let result = hub
                    .library_probe(alias.as_deref())
                    .map_err(|error| CliError::new(hub_error_message(&error)))?;
                if json_output {
                    hub_print_json(&result)?;
                } else {
                    for item in &result.libraries {
                        if item.online {
                            println!(
                                "{} online: library={} schema={} path={}",
                                item.alias,
                                item.served_library_id
                                    .as_deref()
                                    .unwrap_or(&item.library_id),
                                item.schema_version.unwrap_or(0),
                                item.library_path
                            );
                        } else {
                            println!(
                                "{} offline: {}",
                                item.alias,
                                item.error.as_deref().unwrap_or("unknown")
                            );
                        }
                    }
                }
            }
            HubLibraryCommands::Failover {
                alias,
                library,
                runtime_dir,
                data_address,
                admin_address,
                admin_token_env,
                admin_token_file,
                timeout_seconds,
                name,
                weight,
            } => {
                let result = hub
                    .library_failover(LibraryFailoverParams {
                        alias,
                        library_dir: library.to_string_lossy().into_owned(),
                        runtime_dir: runtime_dir.to_string_lossy().into_owned(),
                        data_address,
                        admin_address,
                        admin_token_env,
                        admin_token_file: admin_token_file
                            .map(|path| path.to_string_lossy().into_owned()),
                        timeout_seconds,
                        name,
                        weight,
                    })
                    .map_err(|error| CliError::new(hub_error_message(&error)))?;
                if json_output {
                    hub_print_json(&result)?;
                } else {
                    println!(
                        "Library {} ({}) failed over to {} (old_online={}, shutdown_requested={})",
                        result.library.alias,
                        result.library.library_id,
                        result.library.library_dir,
                        result.old_online,
                        result.shutdown_requested
                    );
                }
            }
        },
        HubCommands::Search {
            query,
            filters,
            filters_file,
            libraries,
            limit,
            cursor,
            result_level,
            preview_kind,
            preview_background,
            preview_columns,
            preview_inline,
            principal_kind,
            principal_id,
        } => {
            let filters = parse_hub_filters(&filters, &filters_file)?;
            let result_level = match result_level.as_str() {
                "asset" => shiori_api::SearchResultLevel::Asset,
                "frame" => shiori_api::SearchResultLevel::Frame,
                _ => {
                    return Err(CliError::with_code(
                        "--result-level must be asset or frame",
                        2,
                    ));
                }
            };
            let preview = if preview_kind.is_some()
                || preview_background.is_some()
                || preview_columns.is_some()
                || preview_inline
            {
                let kind = match preview_kind.as_deref() {
                    Some("contact_sheet") => PreviewKind::ContactSheet,
                    Some("filmstrip") => PreviewKind::Filmstrip,
                    Some(other) => {
                        return Err(CliError::with_code(
                            format!(
                                "--preview-kind must be contact_sheet or filmstrip, got `{other}`"
                            ),
                            2,
                        ));
                    }
                    None => PreviewKind::ContactSheet,
                };
                let background = preview_background
                    .as_deref()
                    .map(parse_preview_background)
                    .transpose()?;
                Some(SearchPreviewRequest {
                    kind,
                    background,
                    inline: preview_inline.then_some(true),
                    columns: preview_columns,
                })
            } else {
                None
            };
            let principal = if principal_kind.is_some() || principal_id.is_some() {
                let state = hub
                    .load_state()
                    .map_err(|error| CliError::new(hub_error_message(&error)))?;
                let mut principal = state.principal;
                if let Some(kind) = principal_kind {
                    principal.kind = parse_principal_kind(&kind)?;
                }
                if let Some(id) = principal_id {
                    if id.trim().is_empty() {
                        return Err(CliError::with_code("--principal-id must not be empty", 2));
                    }
                    principal.id = id;
                }
                Some(principal)
            } else {
                None
            };
            let params = HubSearchParams {
                query,
                filters,
                limit,
                cursor,
                libraries: (!libraries.is_empty()).then_some(libraries),
                principal,
                preview,
                result_level: Some(result_level),
            };
            let result = hub
                .search(params)
                .map_err(|error| CliError::new(hub_error_message(&error)))?;
            if json_output {
                hub_print_json(&result)?;
            } else {
                println!(
                    "Results: {} (has_more={}, truncated={}, online={}/{})",
                    result.items.len(),
                    result.has_more,
                    result.truncated,
                    result.coverage.online,
                    result.coverage.requested
                );
                for item in &result.items {
                    println!(
                        "  [{}] {} @ {}  library={} ({})  score={:.6}  duplicates={}",
                        item.rank,
                        item.card.asset_id,
                        item.card.version_id,
                        item.library_alias,
                        item.library_id,
                        item.score,
                        item.duplicate_sources.len()
                    );
                    if let Some(title) = &item.card.title {
                        println!("      title: {title}");
                    }
                }
                for library in &result.coverage.libraries {
                    if !library.online {
                        println!(
                            "  offline {}: {}",
                            library.library_alias,
                            library.error.as_deref().unwrap_or("unavailable")
                        );
                    }
                }
                if let Some(cursor) = &result.next_cursor {
                    println!("Next cursor: {cursor}");
                }
            }
        }
        HubCommands::Asset { command } => match command {
            HubAssetCommands::Get {
                library,
                asset_id,
                version_id,
                include_suggestions,
            } => {
                let params = AssetsGetParams {
                    items: vec![AssetGetRequest {
                        asset_id,
                        version_id,
                    }],
                    include_suggestions: include_suggestions.then_some(true),
                };
                let result = hub
                    .asset_get(&library, &params)
                    .map_err(|error| CliError::new(hub_error_message(&error)))?;
                if json_output {
                    hub_print_json(&result)?;
                } else {
                    let item = result
                        .result
                        .items
                        .first()
                        .ok_or_else(|| CliError::new("assets.get returned no item"))?;
                    if let Some(asset) = &item.asset {
                        println!("Library: {} ({})", result.library_alias, result.library_id);
                        print_asset_human(asset, item.suggestions.as_ref());
                    }
                }
                if let Some(failure) = result
                    .result
                    .items
                    .iter()
                    .find(|item| !item.ok)
                    .and_then(|item| item.error.as_ref())
                {
                    return Err(CliError::new(client_error_message(ClientError::Api(
                        failure.clone(),
                    ))));
                }
            }
        },
        HubCommands::Preview { command } => match command {
            HubPreviewCommands::Get {
                library,
                asset_id,
                version_id,
                kind,
                sequence,
                frame_key,
                background,
                columns,
                output,
            } => {
                let params = PreviewsGetParams {
                    asset_id,
                    version_id,
                    kind: parse_preview_kind(&kind)?,
                    sequence,
                    frame_key,
                    background: match background.as_deref() {
                        Some(text) => Some(parse_preview_background(text)?),
                        None => None,
                    },
                    columns,
                };
                let result = hub
                    .preview_get(&library, &params)
                    .map_err(|error| CliError::new(hub_error_message(&error)))?;
                if let Some(output) = &output {
                    let read = hub
                        .preview_read(
                            &library,
                            &PreviewReadParams {
                                preview_id: result.result.preview_id.clone(),
                            },
                        )
                        .map_err(|error| CliError::new(hub_error_message(&error)))?;
                    let bytes = decode_base64_std(&read.result.data_base64)?;
                    write_local_file(output, &bytes)?;
                }
                if json_output {
                    hub_print_json(&result)?;
                } else {
                    println!("Library: {} ({})", result.library_alias, result.library_id);
                    preview_manifest_human(&result.result);
                    if let Some(output) = &output {
                        println!("Wrote PNG to {}", output.display());
                    }
                }
            }
            HubPreviewCommands::Read {
                library,
                preview_id,
                output,
            } => {
                let result = hub
                    .preview_read(&library, &PreviewReadParams { preview_id })
                    .map_err(|error| CliError::new(hub_error_message(&error)))?;
                if let Some(output) = &output {
                    let bytes = decode_base64_std(&result.result.data_base64)?;
                    write_local_file(output, &bytes)?;
                }
                if json_output {
                    hub_print_json(&result)?;
                } else {
                    println!("Library: {} ({})", result.library_alias, result.library_id);
                    preview_manifest_human(&result.result.preview);
                    println!(
                        "PNG: {} bytes, sha256 {}",
                        result.result.byte_length, result.result.image_sha256
                    );
                    if let Some(output) = &output {
                        println!("Wrote PNG to {}", output.display());
                    }
                }
            }
        },
        HubCommands::Content { command } => match command {
            HubContentCommands::Read {
                library,
                asset_id,
                version_id,
                file_role,
                ordinal,
                offset,
                max_bytes,
                output,
            } => {
                let params = ContentReadParams {
                    asset_id,
                    version_id,
                    file_role: file_role.as_deref().map(parse_hub_file_role).transpose()?,
                    ordinal,
                    offset,
                    max_bytes,
                };
                let result = hub
                    .content_read(&library, &params)
                    .map_err(|error| CliError::new(hub_error_message(&error)))?;
                if let Some(output) = &output {
                    let bytes = decode_base64_std(&result.result.data_base64)?;
                    write_local_file(output, &bytes)?;
                }
                if json_output {
                    hub_print_json(&result)?;
                } else {
                    println!("Library: {} ({})", result.library_alias, result.library_id);
                    println!(
                        "Content: {} bytes returned from {} (total {}, truncated={})",
                        result.result.bytes_returned,
                        result.result.name,
                        result.result.total_size,
                        result.result.truncated
                    );
                    if let Some(output) = &output {
                        println!("Wrote content to {}", output.display());
                    }
                }
            }
            HubContentCommands::Inspect {
                library,
                asset_id,
                version_id,
                include_units,
                units_limit,
                units_cursor,
            } => {
                let result = hub
                    .content_inspect(
                        &library,
                        &ContentInspectParams {
                            asset_id,
                            version_id,
                            include_units: include_units.then_some(true),
                            units_limit,
                            units_cursor,
                        },
                    )
                    .map_err(|error| CliError::new(hub_error_message(&error)))?;
                if json_output {
                    hub_print_json(&result)?;
                } else {
                    println!("Library: {} ({})", result.library_alias, result.library_id);
                    print_content_inspect_human(&result.result);
                }
            }
        },
        HubCommands::Tenant { command } => match command {
            HubTenantCommands::List { all } => {
                let result = hub
                    .tenant_list(all)
                    .map_err(|error| CliError::new(hub_error_message(&error)))?;
                if json_output {
                    hub_print_json(&result)?;
                } else {
                    for tenant in &result.tenants {
                        println!(
                            "{} libraries={} max_libraries={} max_transfer_bytes={}",
                            tenant.tenant_id,
                            tenant.libraries,
                            tenant
                                .quota
                                .max_libraries
                                .map(|value| value.to_string())
                                .unwrap_or_else(|| "unlimited".to_string()),
                            tenant
                                .quota
                                .max_transfer_bytes
                                .map(|value| value.to_string())
                                .unwrap_or_else(|| "unlimited".to_string())
                        );
                    }
                }
            }
            HubTenantCommands::Get => {
                let result = hub
                    .tenant_get()
                    .map_err(|error| CliError::new(hub_error_message(&error)))?;
                if json_output {
                    hub_print_json(&result)?;
                } else {
                    println!(
                        "Tenant {} libraries={} max_libraries={} max_transfer_bytes={}",
                        result.tenant_id,
                        result.libraries,
                        result
                            .quota
                            .max_libraries
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| "unlimited".to_string()),
                        result
                            .quota
                            .max_transfer_bytes
                            .map(|value| value.to_string())
                            .unwrap_or_else(|| "unlimited".to_string())
                    );
                }
            }
            HubTenantCommands::SetQuota {
                max_libraries,
                max_transfer_bytes,
                clear,
            } => {
                if clear && (max_libraries.is_some() || max_transfer_bytes.is_some()) {
                    return Err(CliError::with_code(
                        "--clear cannot be combined with quota fields",
                        2,
                    ));
                }
                if !clear && max_libraries.is_none() && max_transfer_bytes.is_none() {
                    return Err(CliError::with_code(
                        "set-quota requires --max-libraries, --max-transfer-bytes or --clear",
                        2,
                    ));
                }
                let quota = TenantQuota {
                    max_libraries,
                    max_transfer_bytes,
                };
                let result = hub
                    .tenant_set_quota(quota)
                    .map_err(|error| CliError::new(hub_error_message(&error)))?;
                if json_output {
                    hub_print_json(&result)?;
                } else {
                    println!("Tenant {} quota updated", result.tenant_id);
                }
            }
        },
        HubCommands::Transfer { command } => match command {
            HubTransferCommands::Plan {
                source,
                target,
                asset_id,
                placement,
            } => {
                let placement_override = placement.map(|path| Placement { path });
                let result = hub
                    .transfer_plan(TransferPlanParams {
                        source,
                        target,
                        asset_id,
                        placement_override,
                    })
                    .map_err(|error| CliError::new(hub_error_message(&error)))?;
                if json_output {
                    hub_print_json(&result)?;
                } else {
                    print_transfer_plan_human(&result);
                }
            }
            HubTransferCommands::Commit {
                transfer_id,
                plan,
                source,
                target,
                asset_id,
                placement,
                stop_after,
            } => {
                let transfer_id = match (transfer_id, plan) {
                    (Some(id), None) => Some(id),
                    (None, Some(plan)) => {
                        let trimmed = plan.trim();
                        let candidate = if trimmed.starts_with('{') || Path::new(trimmed).is_file()
                        {
                            load_json_or_file(trimmed, "plan").ok().and_then(|value| {
                                value
                                    .get("transfer_id")
                                    .and_then(Value::as_str)
                                    .map(str::to_string)
                            })
                        } else {
                            None
                        };
                        Some(candidate.unwrap_or_else(|| trimmed.to_string()))
                    }
                    (None, None) => None,
                    (Some(_), Some(_)) => unreachable!("clap conflicts"),
                };
                let result = hub
                    .transfer_commit(TransferCommitParams {
                        transfer_id,
                        source,
                        target,
                        asset_id,
                        placement_override: placement.map(|path| Placement { path }),
                        stop_after,
                    })
                    .map_err(|error| CliError::new(hub_error_message(&error)))?;
                if json_output {
                    hub_print_json(&result)?;
                } else {
                    print_transfer_status_human(&result);
                }
            }
            HubTransferCommands::Status { transfer_id } => {
                let result = hub
                    .transfer_status(&transfer_id)
                    .map_err(|error| CliError::new(hub_error_message(&error)))?;
                if json_output {
                    hub_print_json(&result)?;
                } else {
                    print_transfer_status_human(&result);
                }
            }
            HubTransferCommands::Resume { transfer_id, all } => match (transfer_id, all) {
                (Some(_), true) | (None, false) => {
                    return Err(CliError::with_code(
                        "resume requires exactly one of --transfer-id or --all",
                        2,
                    ));
                }
                (Some(transfer_id), false) => {
                    let result = hub
                        .transfer_resume_one(&transfer_id)
                        .map_err(|error| CliError::new(hub_error_message(&error)))?;
                    if json_output {
                        hub_print_json(&result)?;
                    } else {
                        print_transfer_status_human(&result);
                    }
                }
                (None, true) => {
                    let result = hub
                        .transfer_resume_all()
                        .map_err(|error| CliError::new(hub_error_message(&error)))?;
                    if json_output {
                        hub_print_json(&result)?;
                    } else {
                        for item in &result.items {
                            match (&item.result, &item.error) {
                                (Some(result), _) => {
                                    print_transfer_status_human(result);
                                }
                                (None, Some(error)) => {
                                    println!("{}: {}", item.transfer_id, hub_error_message(error));
                                }
                                _ => {}
                            }
                        }
                    }
                }
            },
            HubTransferCommands::List => {
                let result = hub
                    .transfer_list()
                    .map_err(|error| CliError::new(hub_error_message(&error)))?;
                if json_output {
                    hub_print_json(&result)?;
                } else {
                    if result.transfers.is_empty() {
                        println!("No transfers recorded");
                    }
                    for transfer in &result.transfers {
                        println!(
                            "{}  state={}  asset={}  {} -> {}",
                            transfer.transfer_id,
                            transfer.state,
                            transfer.asset_id,
                            transfer.source.alias,
                            transfer.target.alias
                        );
                    }
                }
            }
        },
    }
    Ok(())
}

fn print_transfer_plan_human(plan: &TransferPlanResult) {
    println!(
        "Transfer plan {}: {} -> {} asset={} class={:?}",
        plan.transfer_id, plan.source.alias, plan.target.alias, plan.asset_id, plan.asset_class
    );
    println!(
        "Version: {} (metadata_revision={}, files={}, bytes={})",
        plan.source_version_id, plan.metadata_revision, plan.file_count, plan.total_size_bytes
    );
    println!("Package: {}", plan.package_dir);
    println!("Placement: {}", plan.placement.path);
    println!("Ready: {}", plan.ready);
    for blocker in &plan.blockers {
        println!("  blocker {}: {}", blocker.code, blocker.message);
    }
    println!("Steps: {}", plan.steps.join(" -> "));
}

fn print_transfer_status_human(status: &TransferStatusView) {
    let record = &status.record;
    println!(
        "Transfer {}: state={} asset={} {} -> {}",
        record.transfer_id, record.state, record.asset_id, record.source.alias, record.target.alias
    );
    if let Some(digest) = &record.package_digest {
        println!("Package digest: {digest}");
    }
    println!("Package: {}", record.package_dir);
    if let Some(placement) = &record.imported_placement {
        println!("Imported placement: {placement}");
    }
    if let Some(current) = &record.current_version_id {
        println!("Current version: {current}");
    }
    println!(
        "Online: source={} target={}",
        status.source_online, status.target_online
    );
    if let Some(verified) = status.verified {
        println!("Verified: {verified}");
    }
    for note in &status.verification {
        println!("  verification: {note}");
    }
    for step in &record.steps {
        println!("  step {}: {} at {}", step.step, step.status, step.at);
    }
    if let Some(error) = &record.last_error {
        println!("Last error: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::rebuild_wait_complete;
    use shiori_api::JobDiagnoseQueue;

    fn queue(kind: &str) -> JobDiagnoseQueue {
        JobDiagnoseQueue {
            kind: kind.to_string(),
            status: "running".to_string(),
            count: 1,
            oldest_age_seconds: 1,
        }
    }

    #[test]
    fn rebuild_wait_only_waits_for_derived_related_jobs() {
        assert!(rebuild_wait_complete(0, false, &[]));
        assert!(rebuild_wait_complete(
            0,
            false,
            &[
                queue("analysis_batch"),
                queue("export_assets"),
                queue("import_commit"),
                queue("save_as"),
            ]
        ));
        assert!(!rebuild_wait_complete(
            0,
            false,
            &[queue("analysis_batch"), queue("derived.preview")]
        ));
        assert!(!rebuild_wait_complete(
            0,
            false,
            &[queue("derived_preview")]
        ));
        assert!(!rebuild_wait_complete(0, false, &[queue("derived")]));
        assert!(!rebuild_wait_complete(1, false, &[]));
        assert!(!rebuild_wait_complete(0, true, &[]));
    }
}
