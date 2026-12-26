//! `shiori backup create|verify|restore`.

use std::path::Path;

use shiori_api::{
    BackupCreateParams, BackupInfo, BackupRestoreParams, BackupVerifyParams, BackupVerifyResult,
    RestoreResult,
};

use super::args::BackupCommands;
use super::{CliError, admin_client, client_error_message, print_json};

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

pub(crate) fn cmd_backup(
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
