//! `shiori upload` — controlled upload sessions.

use std::fs::{self};
use std::path::Path;

use shiori_api::{
    AssetView, CreateUploadSessionParams, FileSpec, FrameStructureCandidateSource,
    FrameStructureDiff, FrameStructureMode, FrameStructureSpec, FrameStructureSummary,
    LifecycleItemStatus, LifecycleState, ListUploadSessionsParams, MachineSuggestions,
    MoveAssetItemStatus, Placement, PlannedVersion, PurgeItemStatus, RestoreVersionStatus,
    SetFrameStructureStatus, UploadCancelParams, UploadPutParams, UploadPutResult,
    UploadSealParams, UploadSessionInfo, UploadSessionStatus, VersionOrigin, VersionView,
};

use super::args::UploadCommands;
use super::session::asset_class_name;
use super::{
    CliError, admin_client, client_error_message, load_items_value, load_json_or_file, print_json,
};

pub(crate) fn source_selector_parts(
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

pub(crate) fn frame_structure_candidate_source_name(
    source: FrameStructureCandidateSource,
) -> &'static str {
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

pub(crate) fn lifecycle_state_name(state: LifecycleState) -> &'static str {
    match state {
        LifecycleState::Active => "active",
        LifecycleState::Trashed => "trashed",
        LifecycleState::Purged => "purged",
    }
}

pub(crate) fn lifecycle_item_status_name(status: LifecycleItemStatus) -> &'static str {
    match status {
        LifecycleItemStatus::Trashed => "trashed",
        LifecycleItemStatus::WouldTrash => "would_trash",
        LifecycleItemStatus::Restored => "restored",
        LifecycleItemStatus::WouldRestore => "would_restore",
        LifecycleItemStatus::Unchanged => "unchanged",
        LifecycleItemStatus::Failed => "failed",
    }
}

pub(crate) fn move_item_status_name(status: MoveAssetItemStatus) -> &'static str {
    match status {
        MoveAssetItemStatus::Moved => "moved",
        MoveAssetItemStatus::WouldMove => "would_move",
        MoveAssetItemStatus::Unchanged => "unchanged",
        MoveAssetItemStatus::WouldUnchanged => "would_unchanged",
        MoveAssetItemStatus::Failed => "failed",
    }
}

pub(crate) fn set_frame_structure_status_name(status: SetFrameStructureStatus) -> &'static str {
    match status {
        SetFrameStructureStatus::Updated => "updated",
        SetFrameStructureStatus::WouldUpdate => "would_update",
        SetFrameStructureStatus::Unchanged => "unchanged",
        SetFrameStructureStatus::WouldUnchanged => "would_unchanged",
    }
}

pub(crate) fn restore_version_status_name(status: RestoreVersionStatus) -> &'static str {
    match status {
        RestoreVersionStatus::Restored => "restored",
        RestoreVersionStatus::WouldRestore => "would_restore",
        RestoreVersionStatus::Unchanged => "unchanged",
        RestoreVersionStatus::WouldUnchanged => "would_unchanged",
    }
}

pub(crate) fn purge_item_status_name(status: PurgeItemStatus) -> &'static str {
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

pub(crate) fn frame_structure_summary_text(summary: &FrameStructureSummary) -> String {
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

pub(crate) fn frame_structure_diff_text(diff: &FrameStructureDiff) -> String {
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

pub(crate) fn print_version_brief(version: &VersionView) {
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

pub(crate) fn print_plan_human(plan: &PlannedVersion) {
    println!(
        "Plan: class={} files={} {}",
        asset_class_name(plan.asset_class),
        plan.file_refs.len(),
        frame_structure_summary_text(&plan.frame_structure_summary)
    );
}

pub(crate) fn print_asset_human(asset: &AssetView, suggestions: Option<&MachineSuggestions>) {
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

pub(crate) fn parse_files_arg(raw: &str) -> Result<Vec<FileSpec>, CliError> {
    load_items_value(raw, "files", "files")?
        .into_iter()
        .map(|value| {
            serde_json::from_value::<FileSpec>(value)
                .map_err(|error| CliError::new(format!("invalid file spec: {error}")))
        })
        .collect()
}

pub(crate) fn parse_frame_structure_arg(raw: &str) -> Result<FrameStructureSpec, CliError> {
    let value = load_json_or_file(raw, "frame structure")?;
    serde_json::from_value::<FrameStructureSpec>(value)
        .map_err(|error| CliError::new(format!("invalid frame structure: {error}")))
}

pub(crate) fn cmd_upload(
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
