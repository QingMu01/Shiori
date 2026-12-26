//! Sub-commands for rights, access rules, search service, approvals, metadata, collections, field policies, tag promotion, controlled terms, audit, events, conflict decisions and backup.

use clap::Subcommand;

#[derive(Subcommand)]
pub(crate) enum RightsCommands {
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
pub(crate) enum AccessRuleCommands {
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
pub(crate) enum SearchServiceCommands {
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
pub(crate) enum BackupCommands {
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
pub(crate) enum ApprovalCommands {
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
pub(crate) enum ApprovalPolicyCommands {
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
pub(crate) enum MetadataCommands {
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
pub(crate) enum CollectionCommands {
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
pub(crate) enum FieldPolicyCommands {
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
pub(crate) enum TagPromotionCommands {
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
pub(crate) enum ControlledTermsCommands {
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
pub(crate) enum AuditCommands {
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
pub(crate) enum EventsCommands {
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
pub(crate) enum ConflictDecisionCommands {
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
