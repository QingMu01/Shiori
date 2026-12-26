//! Sub-commands for Core, sessions, import roots, import/export, upload, assets, retention, candidates, jobs, maintenance and media.

use std::path::PathBuf;

use clap::Subcommand;

#[derive(Subcommand)]
pub(crate) enum CoreCommands {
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
pub(crate) enum SessionCommands {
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
pub(crate) enum ImportRootCommands {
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
pub(crate) enum ExportCommands {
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
pub(crate) enum ImportCommands {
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
pub(crate) enum UploadCommands {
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
pub(crate) enum AssetCommands {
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
pub(crate) enum RetentionCommands {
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
pub(crate) enum CandidateCommands {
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
        /// Frame selection when --frame-key and no captured frame key apply (representative)
        #[arg(long, value_name = "representative")]
        frame_selector: Option<String>,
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
pub(crate) enum JobCommands {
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
pub(crate) enum MaintenanceCommands {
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
pub(crate) enum MediaCommands {
    /// Work with timed-media derived index jobs
    Index {
        #[command(subcommand)]
        command: MediaIndexCommands,
    },
}

#[derive(Subcommand)]
pub(crate) enum MediaIndexCommands {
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
