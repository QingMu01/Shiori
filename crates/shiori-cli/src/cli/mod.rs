//! Command implementations for the `shiori` CLI.
//!
//! `run` dispatches the parsed command tree (`args`) to one module per
//! command family; this file also holds the error type and the helpers that
//! every command shares (runtime directory lookup, JSON output, Core clients).

pub(crate) mod access;
pub(crate) mod analysis;
pub(crate) mod approval;
pub(crate) mod args;
pub(crate) mod asset;
pub(crate) mod audit;
pub(crate) mod backup;
pub(crate) mod candidates;
pub(crate) mod content;
pub(crate) mod core;
pub(crate) mod export;
pub(crate) mod hub;
pub(crate) mod import;
pub(crate) mod jobs;
pub(crate) mod maintenance;
pub(crate) mod metadata;
pub(crate) mod policy;
pub(crate) mod preview;
pub(crate) mod rights;
pub(crate) mod search;
pub(crate) mod session;
pub(crate) mod upload;
pub(crate) mod workspace;

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use shiori_api::{ApiClient, ClientError};

use self::access::{cmd_access_rule, cmd_search_service};
use self::analysis::cmd_analysis;
use self::approval::cmd_approval;
use self::args::{
    Cli, Commands, CoreCommands, ImportCommands, ImportRootCommands, JobCommands, PreviewCommands,
    SessionCommands,
};
use self::asset::{cmd_asset, cmd_retention};
use self::audit::{cmd_audit, cmd_conflict_decisions, cmd_events};
use self::backup::cmd_backup;
use self::candidates::cmd_candidate;
use self::content::{cmd_content, cmd_media};
use self::core::{
    cmd_core_restart, cmd_core_start, cmd_core_status, cmd_core_stop, cmd_core_upgrade,
};
use self::export::cmd_export;
use self::hub::cmd_hub;
use self::import::{
    ImportPlanArgs, cmd_import_commit, cmd_import_plan, cmd_import_root_add, cmd_import_root_list,
    cmd_import_root_remove,
};
use self::jobs::{cmd_job_cancel, cmd_job_diagnose, cmd_job_get, cmd_job_list};
use self::maintenance::cmd_maintenance;
use self::metadata::{cmd_collection, cmd_metadata};
use self::policy::{cmd_controlled_terms, cmd_field_policy, cmd_tag_promotion};
use self::preview::{
    PreviewGetArgs, PreviewModelArgs, PreviewTimedArgs, cmd_preview_get, cmd_preview_model,
    cmd_preview_read, cmd_preview_timed,
};
use self::rights::cmd_rights;
use self::search::{FindSimilarArgs, SearchArgs, cmd_find_similar, cmd_search};
use self::session::{
    IssueArgs, cmd_capabilities, cmd_session_issue, cmd_session_list, cmd_session_refresh,
    cmd_session_revoke, cmd_session_set_tier,
};
use self::upload::cmd_upload;
use self::workspace::cmd_workspace;

pub(crate) struct CliError {
    pub(crate) message: String,
    pub(crate) exit_code: u8,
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

pub(crate) fn run(cli: Cli, runtime_dir: PathBuf, hub_dir: PathBuf) -> Result<(), CliError> {
    let tenant = cli.tenant.clone();
    match cli.command {
        Commands::Hub { command } => cmd_hub(&hub_dir, cli.json, &tenant, command),
        Commands::Workspace { command } => cmd_workspace(&hub_dir, cli.json, &tenant, command),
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
            category,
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
                category,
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
                frame_selector,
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
                    frame_selector,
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

pub(crate) fn resolve_runtime_dir(explicit: &Option<PathBuf>) -> PathBuf {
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

pub(crate) fn resolve_hub_dir(explicit: &Option<PathBuf>) -> PathBuf {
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

pub(crate) fn ensure_runtime_dir(runtime_dir: &Path) -> Result<(), CliError> {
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

pub(crate) fn print_json(value: &Value) -> Result<(), CliError> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|error| CliError::new(format!("JSON encode failed: {error}")))?;
    println!("{text}");
    Ok(())
}

pub(crate) fn client_error_message(error: ClientError) -> String {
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

pub(crate) fn admin_client(runtime_dir: &Path) -> Result<ApiClient, CliError> {
    ApiClient::connect_admin(runtime_dir)
        .map_err(|error| CliError::new(client_error_message(error)))
}

pub(crate) fn load_json_or_file(raw: &str, label: &str) -> Result<Value, CliError> {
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

pub(crate) fn load_items_value(raw: &str, label: &str, key: &str) -> Result<Vec<Value>, CliError> {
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
