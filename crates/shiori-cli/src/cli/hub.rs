//! `shiori hub library|search|asset|preview|content|transfer|tenant` — the multi-library coordinator front end.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;
use shiori_api::{
    AssetGetRequest, AssetsGetParams, ClientError, ContentInspectParams, ContentReadParams,
    Placement, PreviewKind, PreviewReadParams, PreviewsGetParams, SearchFilters,
    SearchPreviewRequest,
};
use shiori_hub::{
    Hub, HubSearchParams, LibraryFailoverParams, LibraryTransportOptions, TenantQuota,
    TransferCommitParams, TransferPlanParams, TransferPlanResult, TransferStatusView,
};

use super::args::{
    HubAssetCommands, HubCommands, HubContentCommands, HubLibraryCommands, HubPreviewCommands,
    HubTenantCommands, HubTransferCommands,
};
use super::content::print_content_inspect_human;
use super::import::{
    decode_base64_std, parse_frame_selector, parse_preview_background, parse_preview_kind,
    write_local_file,
};
use super::preview::preview_manifest_human;
use super::session::parse_principal_kind;
use super::upload::print_asset_human;
use super::{CliError, client_error_message, load_json_or_file, print_json};

// ---------------------------------------------------------------------------
// Hub (multi-library coordinator) commands
// ---------------------------------------------------------------------------
pub(crate) fn hub_error_message(error: &shiori_hub::HubError) -> String {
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

pub(crate) fn hub_print_json<T: serde::Serialize>(value: &T) -> Result<(), CliError> {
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

pub(crate) fn cmd_hub(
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
                    max_size: None,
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
                frame_selector,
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
                    frame_selector: match frame_selector.as_deref() {
                        Some(text) => Some(parse_frame_selector(text)?),
                        None => None,
                    },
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
                                max_size: None,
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
                    .preview_read(
                        &library,
                        &PreviewReadParams {
                            preview_id,
                            max_size: None,
                        },
                    )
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
