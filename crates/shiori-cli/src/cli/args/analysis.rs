//! Sub-commands for `shiori analysis` (providers, settings, policies, switching and index status).

use clap::Subcommand;
use shiori_api::AssetClass;

use crate::cli::analysis::parse_batch_class;

#[derive(Subcommand)]
pub(crate) enum AnalysisCommands {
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
pub(crate) enum AnalysisSwitchCommands {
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
pub(crate) enum AnalysisIndexCommands {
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
pub(crate) struct AnalysisProviderSetArgs {
    #[arg(long)]
    pub(crate) provider_id: String,
    #[arg(long, default_value = "http_json")]
    pub(crate) kind: String,
    #[arg(long)]
    pub(crate) endpoint: String,
    #[arg(long)]
    pub(crate) model: String,
    #[arg(long)]
    pub(crate) version: String,
    /// Comma-separated tasks. Add multimodal_rerank to visual_embedding to score search frames.
    #[arg(long, value_delimiter = ',')]
    pub(crate) capabilities: Vec<String>,
    #[arg(long)]
    pub(crate) cost_cents_per_call: u64,
    #[arg(long)]
    pub(crate) api_key_env: Option<String>,
    #[arg(long, num_args = 0..=1, default_missing_value = "true", action = clap::ArgAction::Set, value_name = "true|false")]
    pub(crate) enabled: Option<bool>,
    /// Where the provider runs: external (default), local, or hybrid
    #[arg(long, default_value = "external", value_name = "external|local|hybrid")]
    pub(crate) deployment: String,
    /// Tasks executed locally for hybrid providers (repeatable/comma-separated)
    #[arg(
        long = "local-capability",
        value_delimiter = ',',
        value_name = "semantic_analysis|text_embedding|visual_embedding|ocr|transcription"
    )]
    pub(crate) local_capabilities: Vec<String>,
    /// Text and visual embeddings of this provider share one vector space
    #[arg(long)]
    pub(crate) shared_image_text_space: bool,
}

#[derive(Subcommand)]
pub(crate) enum AnalysisProviderCommands {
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
pub(crate) enum AnalysisSettingsCommands {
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
pub(crate) enum AnalysisPolicyCommands {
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
