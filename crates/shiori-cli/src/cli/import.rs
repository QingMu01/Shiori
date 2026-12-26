//! `shiori import-root add|list|remove` and `shiori import plan|commit` (import-root source).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use shiori_api::{
    AddImportRootParams, ClientError, FrameSelector, GetJobParams, ImportCommitParams,
    ImportCommitResult, ImportManifest, ImportPlanParams, ImportPlanResult, ImportPreviewOptions,
    PreviewBackground, PreviewKind, RemoveImportRootParams,
};

use super::jobs::print_job_human;
use super::session::{asset_class_name, preview_kind_name};
use super::upload::{frame_structure_summary_text, source_selector_parts};
use super::{CliError, admin_client, client_error_message, print_json};

pub(crate) fn parse_preview_kind(text: &str) -> Result<PreviewKind, CliError> {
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

pub(crate) fn parse_frame_selector(text: &str) -> Result<FrameSelector, CliError> {
    match text {
        "representative" => Ok(FrameSelector::Representative),
        other => Err(CliError::with_code(
            format!("invalid frame selector `{other}` (expected representative)"),
            2,
        )),
    }
}

pub(crate) fn parse_preview_background(text: &str) -> Result<PreviewBackground, CliError> {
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

pub(crate) fn decode_base64_std(input: &str) -> Result<Vec<u8>, CliError> {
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

pub(crate) fn write_local_file(path: &Path, bytes: &[u8]) -> Result<(), CliError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, bytes)?;
    Ok(())
}

pub(crate) fn cmd_import_root_add(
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

pub(crate) fn cmd_import_root_list(runtime_dir: &Path, json_output: bool) -> Result<(), CliError> {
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

pub(crate) fn cmd_import_root_remove(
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

pub(crate) struct ImportPlanArgs {
    pub(crate) root_id: Option<String>,
    pub(crate) upload_id: Option<String>,
    pub(crate) manifest: PathBuf,
    pub(crate) preview_background: Option<String>,
    pub(crate) preview_columns: Option<u32>,
    pub(crate) idempotency_key: Option<String>,
}

pub(crate) fn cmd_import_plan(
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

pub(crate) fn cmd_import_commit(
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
