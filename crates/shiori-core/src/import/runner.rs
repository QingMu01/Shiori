//! The `import_commit` job runner: staged files, item commit and cancellation.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetClass, ErrorCode, FileRefView, FileRole, ImportCommitItemResult,
    ImportCommitJobResult, JobResult, TechnicalFacts,
};

use super::draft::{
    DraftItemRecord, DraftOwnerInfo, DraftPlan, DraftPrecheckFailureRecord, role_as_str,
    with_file_context,
};
use super::params::{not_found, resolve_import_source_for_import};
use crate::assets;
use crate::jobs::{ClaimedJob, JobRunner};
use crate::process::state::CoreState;
use crate::storage::time::now_rfc3339;

// ---------------------------------------------------------------------------
// import_commit job runner
// ---------------------------------------------------------------------------
pub struct ImportCommitRunner;

pub fn register_default_runner() {
    crate::jobs::register_runner(Arc::new(ImportCommitRunner));
}

struct RunnerDraft {
    draft_id: String,
    root_id: String,
    source_kind: String,
    upload_id: Option<String>,
    owner: DraftOwnerInfo,
    items: Vec<DraftItemRecord>,
    precheck_failures: Vec<DraftPrecheckFailureRecord>,
}

#[allow(clippy::type_complexity)]
fn load_runner_draft(state: &CoreState, job: &ClaimedJob) -> Result<RunnerDraft, ApiError> {
    let draft_id = job
        .payload
        .get("draft_id")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::new(ErrorCode::Internal, "job payload missing draft_id"))?
        .to_string();
    let conn = state.db.lock();
    let row: Option<(
        String,
        String,
        Option<String>,
        String,
        String,
        Option<String>,
        String,
        String,
        String,
        Option<String>,
    )> = crate::storage::db::map_db(
        "runner draft lookup",
        conn.query_row(
            "SELECT root_id, owner_kind, owner_session_id, principal_kind, principal_id,
                    adapter, plan_json, status, source_kind, upload_id
             FROM import_drafts WHERE draft_id = ?1",
            params![draft_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                    row.get(9)?,
                ))
            },
        )
        .optional(),
    )?;
    let Some((
        root_id,
        owner_kind,
        owner_session_id,
        principal_kind,
        principal_id,
        adapter,
        plan_json,
        _status,
        source_kind,
        upload_id,
    )) = row
    else {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "import draft disappeared",
        ));
    };
    let plan: DraftPlan = serde_json::from_str(&plan_json)
        .map_err(|error| crate::storage::db::internal_error("draft plan decode", error))?;
    Ok(RunnerDraft {
        draft_id,
        root_id,
        source_kind,
        upload_id,
        owner: DraftOwnerInfo {
            owner_kind,
            owner_session_id,
            principal_kind,
            principal_id,
            adapter,
        },
        items: plan.items,
        precheck_failures: plan.precheck_failures,
    })
}

fn conflict_source_changed(
    source: &str,
    actual_sha256: Option<&str>,
    actual_size: Option<u64>,
) -> ApiError {
    let mut error = ApiError::new(ErrorCode::Conflict, "source file changed since plan")
        .with_detail("reason", "source_changed")
        .with_detail("source", source);
    if let Some(hash) = actual_sha256 {
        error = error
            .with_detail("actual_sha256", hash)
            .with_detail("sha256", hash);
    }
    if let Some(size) = actual_size {
        error = error.with_detail("actual_size_bytes", size);
    }
    error
}

pub(crate) fn conflict_source_changed_with_role(
    source: &str,
    actual_sha256: Option<&str>,
    actual_size: Option<u64>,
    role: FileRole,
    ordinal: u32,
) -> ApiError {
    conflict_source_changed(source, actual_sha256, actual_size)
        .with_detail("file_role", role_as_str(role))
        .with_detail("file_ordinal", ordinal)
}

fn root_not_authorized_error() -> ApiError {
    ApiError::new(ErrorCode::OutOfScope, "import root is no longer authorized")
        .with_detail("reason", "root_not_authorized")
}

fn record_failure(
    state: &CoreState,
    job_id: &str,
    draft: &RunnerDraft,
    index: u32,
    source: &str,
    error: ApiError,
) -> Result<(), ApiError> {
    let now_text = now_rfc3339();
    let item_result = ImportCommitItemResult {
        index,
        source: source.to_string(),
        ok: false,
        asset_id: None,
        version_id: None,
        error: Some(error.clone()),
    };
    let value = serde_json::to_value(&item_result)
        .map_err(|err| crate::storage::db::internal_error("job item encode", err))?;
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    crate::jobs::mark_item_failed(&tx, job_id, index, &value, &now_text)?;
    let resource = format!("asset_import:{}", draft.draft_id);
    crate::storage::store::insert_audit(
        &tx,
        &crate::storage::store::AuditRecord {
            at: &now_text,
            principal_kind: Some(&draft.owner.principal_kind),
            principal_id: Some(&draft.owner.principal_id),
            session_id: draft.owner.owner_session_id.as_deref(),
            adapter: draft.owner.adapter.as_deref(),
            request_id: Some(job_id),
            command: "assets.import.commit",
            resource: Some(&resource),
            result: error.code.as_str(),
            error_code: Some(error.code.as_str()),
            detail: json!({
                "job_id": job_id,
                "draft_id": draft.draft_id,
                "index": index,
                "source": source,
                "error_code": error.code.as_str(),
            }),
        },
    )
    .map_err(|err| crate::storage::db::internal_error("audit insert", err))?;
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(())
}

fn record_item_failure(
    state: &CoreState,
    job_id: &str,
    draft: &RunnerDraft,
    record: &DraftItemRecord,
    error: ApiError,
) -> Result<(), ApiError> {
    record_failure(state, job_id, draft, record.index, &record.source, error)
}

#[derive(Debug)]
enum ItemFailure {
    Deterministic(ApiError),
    Transient(ApiError),
}

struct CommitSourceFile {
    role: FileRole,
    ordinal: u32,
    source: String,
    name: String,
    source_sha256: String,
    size_bytes: u64,
    mime: String,
    relative_path: Option<String>,
    technical_facts: TechnicalFacts,
}

struct StagedCommitFile {
    role: FileRole,
    ordinal: u32,
    name: String,
    mime: String,
    relative_path: Option<String>,
    technical_facts: TechnicalFacts,
    placed: crate::storage::blob::PlacedBlob,
}

enum RunnerSource {
    Root { root_path: String },
    Upload { base_dir: PathBuf },
}

impl RunnerSource {
    fn resolve(&self, state: &CoreState, source: &str) -> Result<PathBuf, ApiError> {
        match self {
            RunnerSource::Root { root_path } => {
                resolve_import_source_for_import(state, Path::new(root_path), source)
            }
            RunnerSource::Upload { base_dir } => {
                crate::import::upload::validate_source_relative_path(source)?;
                crate::import::upload::resolve_upload_source_path(base_dir, source)
            }
        }
    }
}

fn runner_source(state: &CoreState, draft: &RunnerDraft) -> Result<RunnerSource, ItemFailure> {
    if draft.source_kind == "upload" {
        let Some(upload_id) = draft.upload_id.as_deref() else {
            return Err(ItemFailure::Transient(ApiError::new(
                ErrorCode::Internal,
                "upload draft is missing upload_id",
            )));
        };
        Ok(RunnerSource::Upload {
            base_dir: crate::import::upload::upload_dir_path(state.library.root(), upload_id),
        })
    } else {
        let root_path: Option<String> = {
            let conn = state.db.lock();
            crate::import::roots::find_root(&conn, &draft.root_id)
                .map_err(ItemFailure::Transient)?
                .map(|root| root.path)
        };
        let Some(root_path) = root_path else {
            return Err(ItemFailure::Deterministic(root_not_authorized_error()));
        };
        if !Path::new(&root_path).is_dir() {
            return Err(ItemFailure::Deterministic(root_not_authorized_error()));
        }
        Ok(RunnerSource::Root { root_path })
    }
}

fn commit_item(
    state: &CoreState,
    job: &ClaimedJob,
    draft: &RunnerDraft,
    record: &DraftItemRecord,
) -> Result<(), ItemFailure> {
    let source = runner_source(state, draft)?;
    let package_relative_path = |source_path: &str| -> Option<String> {
        if record.content.is_some() || record.content_deferred {
            Some(
                crate::content::normalize_reference(source_path)
                    .unwrap_or_else(|| source_path.to_string()),
            )
        } else {
            None
        }
    };
    let mut planned = Vec::with_capacity(1 + record.extra_files.len());
    planned.push(CommitSourceFile {
        role: FileRole::Primary,
        ordinal: 0,
        source: record.source.clone(),
        name: record.file_name.clone(),
        source_sha256: record.source_sha256.clone(),
        size_bytes: record.size_bytes,
        mime: record.mime.clone(),
        relative_path: package_relative_path(&record.source),
        technical_facts: record.technical_facts.clone(),
    });
    for extra in &record.extra_files {
        planned.push(CommitSourceFile {
            role: extra.role,
            ordinal: extra.ordinal,
            source: extra.source.clone(),
            name: extra.name.clone(),
            source_sha256: extra.sha256.clone(),
            size_bytes: extra.size_bytes,
            mime: extra.mime.clone(),
            relative_path: package_relative_path(&extra.source),
            technical_facts: extra.technical_facts.clone(),
        });
    }
    let use_raw_staging = record.mime != "image/png";
    let mut resolved = Vec::with_capacity(planned.len());
    for file in planned {
        let source_path = match source.resolve(state, &file.source) {
            Ok(path) => path,
            Err(error) => {
                return Err(ItemFailure::Deterministic(with_file_context(
                    error,
                    &file.source,
                    file.role,
                    file.ordinal,
                )));
            }
        };
        match crate::preview::media::file_sha256(&source_path) {
            Ok((actual_sha, actual_size)) => {
                if actual_sha != file.source_sha256 || actual_size != file.size_bytes {
                    return Err(ItemFailure::Deterministic(
                        conflict_source_changed_with_role(
                            &file.source,
                            Some(&actual_sha),
                            Some(actual_size),
                            file.role,
                            file.ordinal,
                        ),
                    ));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(ItemFailure::Deterministic(not_found()));
            }
            Err(_) => {
                return Err(ItemFailure::Transient(ApiError::new(
                    ErrorCode::Internal,
                    "failed to read source file",
                )));
            }
        }
        resolved.push((file, source_path));
    }
    let deferred_parsed: Option<crate::content::ParsedContent> = if record.content_deferred {
        let parsed = (|| -> Result<crate::content::ParsedContent, ItemFailure> {
            let model_package = record.asset_class == AssetClass::Model;
            let mut texture_budget = crate::content::model::TextureBudget::new();
            let mut package_files = Vec::with_capacity(resolved.len());
            for (file, source_path) in &resolved {
                let (bytes, sha256, size_bytes) =
                    match crate::preview::media::read_source_bytes(source_path) {
                        Ok(value) => value,
                        Err(error) if error.code == ErrorCode::NotFound => {
                            return Err(ItemFailure::Deterministic(not_found()));
                        }
                        Err(_) => {
                            return Err(ItemFailure::Deterministic(
                                conflict_source_changed_with_role(
                                    &file.source,
                                    None,
                                    None,
                                    file.role,
                                    file.ordinal,
                                ),
                            ));
                        }
                    };
                if sha256 != file.source_sha256 || size_bytes != file.size_bytes {
                    return Err(ItemFailure::Deterministic(
                        conflict_source_changed_with_role(
                            &file.source,
                            Some(&sha256),
                            Some(size_bytes),
                            file.role,
                            file.ordinal,
                        ),
                    ));
                }
                let pixels = if crate::content::is_still_image_mime(&file.mime) {
                    if model_package
                        && let Err(error) = texture_budget.reserve_source_bytes(bytes.len() as u64)
                    {
                        return Err(ItemFailure::Deterministic(with_file_context(
                            error,
                            &file.source,
                            file.role,
                            file.ordinal,
                        )));
                    }
                    let decoded =
                        crate::preview::media::decode_still_image_bytes(&file.mime, &bytes)
                            .map_err(|error| {
                                ItemFailure::Deterministic(with_file_context(
                                    error,
                                    &file.source,
                                    file.role,
                                    file.ordinal,
                                ))
                            })?;
                    if model_package
                        && let Err(error) =
                            texture_budget.reserve_dimensions(decoded.width, decoded.height)
                    {
                        return Err(ItemFailure::Deterministic(with_file_context(
                            error,
                            &file.source,
                            file.role,
                            file.ordinal,
                        )));
                    }
                    Some(decoded)
                } else {
                    None
                };
                let relative_path =
                    package_relative_path(&file.source).unwrap_or_else(|| file.source.clone());
                package_files.push(crate::content::PackageFile {
                    role: file.role,
                    ordinal: file.ordinal,
                    relative_path,
                    name: file.name.clone(),
                    mime: file.mime.clone(),
                    bytes,
                    sha256,
                    size_bytes,
                    technical_facts: file.technical_facts.clone(),
                    pixels,
                });
            }
            let Some(primary) = package_files.first().cloned() else {
                return Err(ItemFailure::Deterministic(ApiError::new(
                    ErrorCode::Internal,
                    "draft has no source files",
                )));
            };
            let temp_dir = state.library.root().join("tmp").join("content");
            let parsed = crate::content::parse_package(&primary, &package_files[1..], &temp_dir)
                .map_err(ItemFailure::Deterministic)?;
            if parsed.asset_class != record.asset_class {
                return Err(ItemFailure::Deterministic(
                    ApiError::new(ErrorCode::Conflict, "source content changed since plan")
                        .with_detail("reason", "source_changed")
                        .with_detail("source", record.source.clone()),
                ));
            }
            Ok(parsed)
        })()?;
        Some(parsed)
    } else {
        None
    };
    let mut staged_files = Vec::with_capacity(resolved.len());
    for (file, source_path) in resolved {
        let (sha256, size_bytes, placed) = if use_raw_staging {
            let staged = match crate::storage::blob::stage_raw_source_file(
                state.library.root(),
                &source_path,
                file.name.clone(),
                file.mime.clone(),
            ) {
                Ok(staged) => staged,
                Err(error) if error.code == ErrorCode::NotFound => {
                    return Err(ItemFailure::Deterministic(not_found()));
                }
                Err(error) if error.code == ErrorCode::Internal => {
                    return Err(ItemFailure::Transient(error));
                }
                Err(_error) => {
                    return Err(ItemFailure::Deterministic(
                        conflict_source_changed_with_role(
                            &file.source,
                            None,
                            None,
                            file.role,
                            file.ordinal,
                        ),
                    ));
                }
            };
            let sha256 = staged.sha256.clone();
            let size_bytes = staged.size_bytes;
            let placed = match staged.finalize() {
                Ok(placed) => placed,
                Err(error)
                    if error.code == ErrorCode::Internal
                        || error.code == ErrorCode::RateLimited =>
                {
                    return Err(ItemFailure::Transient(error));
                }
                Err(error) => return Err(ItemFailure::Deterministic(error)),
            };
            (sha256, size_bytes, placed)
        } else {
            let staged = match crate::storage::blob::stage_source_file(
                state.library.root(),
                &source_path,
                file.name.clone(),
            ) {
                Ok(staged) => staged,
                Err(error) if error.code == ErrorCode::NotFound => {
                    return Err(ItemFailure::Deterministic(not_found()));
                }
                Err(error) if error.code == ErrorCode::Internal => {
                    return Err(ItemFailure::Transient(error));
                }
                Err(_error) => {
                    return Err(ItemFailure::Deterministic(
                        conflict_source_changed_with_role(
                            &file.source,
                            None,
                            None,
                            file.role,
                            file.ordinal,
                        ),
                    ));
                }
            };
            let sha256 = staged.sha256.clone();
            let size_bytes = staged.size_bytes;
            let placed = match staged.finalize() {
                Ok(placed) => placed,
                Err(error)
                    if error.code == ErrorCode::Internal
                        || error.code == ErrorCode::RateLimited =>
                {
                    return Err(ItemFailure::Transient(error));
                }
                Err(error) => return Err(ItemFailure::Deterministic(error)),
            };
            (sha256, size_bytes, placed)
        };
        if sha256 != file.source_sha256 || size_bytes != file.size_bytes {
            return Err(ItemFailure::Deterministic(
                conflict_source_changed_with_role(
                    &file.source,
                    Some(&sha256),
                    Some(size_bytes),
                    file.role,
                    file.ordinal,
                ),
            ));
        }
        staged_files.push(StagedCommitFile {
            role: file.role,
            ordinal: file.ordinal,
            name: file.name,
            mime: file.mime,
            relative_path: file.relative_path,
            technical_facts: file.technical_facts,
            placed,
        });
    }
    let now_text = now_rfc3339();
    let asset_id = uuid::Uuid::new_v4().to_string();
    let version_id = uuid::Uuid::new_v4().to_string();
    let file_refs: Vec<FileRefView> = staged_files
        .iter()
        .map(|file| FileRefView {
            role: file.role,
            ordinal: file.ordinal,
            name: file.name.clone(),
            mime: file.mime.clone(),
            blob_sha256: file.placed.sha256.clone(),
            size_bytes: file.placed.size_bytes,
            relative_path: file.relative_path.clone(),
            technical_facts: Some(file.technical_facts.clone()),
        })
        .collect();
    let field_source = draft.owner.field_source(&now_text);
    let created_by = draft.owner.actor_ref();
    let event_actor = json!({
        "principal_kind": draft.owner.principal_kind.clone(),
        "principal_id": draft.owner.principal_id.clone(),
        "session_id": draft.owner.owner_session_id.clone(),
        "adapter": draft.owner.adapter.clone(),
    });
    let result = (|| -> Result<Value, ApiError> {
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        let item_status: Option<String> = crate::storage::db::map_db(
            "job item status read",
            tx.query_row(
                "SELECT status FROM job_items WHERE job_id = ?1 AND item_index = ?2",
                params![job.job_id, record.index],
                |row| row.get(0),
            )
            .optional(),
        )?;
        if item_status.as_deref() != Some("pending") {
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            return Ok(Value::Null);
        }
        // Recheck at commit time so concurrent moves or another item in the
        // same batch cannot create a second active holder at the same path.
        if !crate::assets::placement::is_root(&record.placement.path)
            && let Some(owner) = crate::assets::placement::find_active_placement_owner(
                &tx,
                &record.placement.path,
                None,
            )?
        {
            return Err(crate::assets::placement::placement_conflict_error(
                &owner,
                &record.placement.path,
            ));
        }
        assets::insert_initial_asset(
            &tx,
            &asset_id,
            &version_id,
            record.asset_class,
            &record.placement.path,
            &record.metadata,
            &now_text,
            &created_by,
            &file_refs,
            &record.technical_facts,
            &record.frame_map,
            &record.sequences,
            record.default_sequence.as_deref(),
            &record.frame_structure_summary,
            &field_source,
            Some(&event_actor),
        )?;
        if let Some(parsed) = record.content.as_ref().or(deferred_parsed.as_ref()) {
            crate::content::insert_parsed_content_tx(
                &tx,
                &version_id,
                &asset_id,
                parsed,
                &now_text,
            )?;
        }
        crate::analysis::on_version_created_tx(&tx, &asset_id, &version_id, &now_text)?;
        let resource = format!("asset:{asset_id}");
        crate::storage::store::insert_audit(
            &tx,
            &crate::storage::store::AuditRecord {
                at: &now_text,
                principal_kind: Some(&draft.owner.principal_kind),
                principal_id: Some(&draft.owner.principal_id),
                session_id: draft.owner.owner_session_id.as_deref(),
                adapter: draft.owner.adapter.as_deref(),
                request_id: Some(&job.job_id),
                command: "assets.import.commit",
                resource: Some(&resource),
                result: "ok",
                error_code: None,
                detail: json!({
                    "job_id": job.job_id,
                    "draft_id": draft.draft_id,
                    "asset_id": asset_id,
                    "version_id": version_id,
                    "index": record.index,
                    "source": record.source,
                    "placement": record.placement.path,
                }),
            },
        )
        .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
        let item_result = ImportCommitItemResult {
            index: record.index,
            source: record.source.clone(),
            ok: true,
            asset_id: Some(asset_id.clone()),
            version_id: Some(version_id.clone()),
            error: None,
        };
        let item_value = serde_json::to_value(&item_result)
            .map_err(|error| crate::storage::db::internal_error("job item encode", error))?;
        crate::jobs::mark_item_succeeded(
            &tx,
            &job.job_id,
            record.index,
            Some(&asset_id),
            &item_value,
            &now_text,
        )?;
        crate::process::fault::trigger("tx.after_authority_writes_before_commit");
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        Ok(item_value)
    })();
    match result {
        Ok(_) => {
            drop(staged_files);
            Ok(())
        }
        Err(error) => {
            let transient = error.code == ErrorCode::Internal;
            drop(staged_files);
            if transient {
                Err(ItemFailure::Transient(error))
            } else {
                Err(ItemFailure::Deterministic(error))
            }
        }
    }
}

fn load_import_job_result_items(
    conn: &Connection,
    job_id: &str,
) -> Result<Vec<ImportCommitItemResult>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "import job result items prepare",
        conn.prepare(
            "SELECT item_index, result_json FROM job_items
             WHERE job_id = ?1 ORDER BY item_index ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![job_id], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("import job result items query", rows)?;
    drop(statement);
    let mut items = Vec::with_capacity(rows.len());
    for (index, result_json) in rows {
        let result_json = result_json
            .ok_or_else(|| ApiError::new(ErrorCode::Internal, "job item result is missing"))?;
        let item: ImportCommitItemResult = serde_json::from_str(&result_json)
            .map_err(|error| crate::storage::db::internal_error("job item result decode", error))?;
        if item.index as i64 != index {
            return Err(ApiError::new(
                ErrorCode::Internal,
                "job item index mismatch",
            ));
        }
        items.push(item);
    }
    Ok(items)
}

fn encode_import_job_result(
    conn: &Connection,
    job_id: &str,
    draft_id: &str,
) -> Result<Value, ApiError> {
    let items = load_import_job_result_items(conn, job_id)?;
    let success_count = items.iter().filter(|item| item.ok).count() as u32;
    let failure_count = (items.len() as u32).saturating_sub(success_count);
    let job_result = ImportCommitJobResult {
        draft_id: draft_id.to_string(),
        items,
        success_count,
        failure_count,
    };
    serde_json::to_value(JobResult::ImportCommit(job_result))
        .map_err(|error| crate::storage::db::internal_error("job result encode", error))
}

fn load_job_draft_id(conn: &Connection, job_id: &str) -> Result<String, ApiError> {
    let payload_json: Option<String> = crate::storage::db::map_db(
        "import job payload read",
        conn.query_row(
            "SELECT payload_json FROM jobs WHERE job_id = ?1",
            params![job_id],
            |row| row.get(0),
        )
        .optional(),
    )?;
    let Some(payload_json) = payload_json else {
        return Ok(String::new());
    };
    let payload: Value = serde_json::from_str(&payload_json).unwrap_or(Value::Null);
    Ok(payload
        .get("draft_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string())
}

/// Closes pending import items as failed (`job_cancelled`) and builds the
/// terminal summary from the persisted item results, preserving committed
/// items and their assets.
pub(crate) fn finalize_cancelled_import_job_tx(
    conn: &Connection,
    job_id: &str,
    now_text: &str,
) -> Result<Value, ApiError> {
    let cancel_error = crate::jobs::job_failed_error(job_id, "job_cancelled");
    crate::jobs::fail_pending_items_quiet(conn, job_id, now_text, |index, payload| {
        let source = payload
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let item = ImportCommitItemResult {
            index,
            source,
            ok: false,
            asset_id: None,
            version_id: None,
            error: Some(cancel_error.clone()),
        };
        serde_json::to_value(&item)
            .map_err(|error| crate::storage::db::internal_error("job item encode", error))
    })?;
    let draft_id = load_job_draft_id(conn, job_id)?;
    encode_import_job_result(conn, job_id, &draft_id)
}

impl JobRunner for ImportCommitRunner {
    fn kind(&self) -> &'static str {
        "import_commit"
    }

    fn run(&self, state: &CoreState, job: &ClaimedJob) -> Result<Value, ApiError> {
        let draft = load_runner_draft(state, job)?;
        let completed = {
            let conn = state.db.lock();
            crate::jobs::completed_items(&conn, &job.job_id)?
        };
        for failure in &draft.precheck_failures {
            if completed.contains_key(&failure.index) {
                continue;
            }
            record_failure(
                state,
                &job.job_id,
                &draft,
                failure.index,
                &failure.source,
                failure.error.clone(),
            )?;
        }
        for record in &draft.items {
            if completed.contains_key(&record.index) {
                continue;
            }
            if crate::jobs::is_cancel_requested(state, &job.job_id) {
                return Err(crate::jobs::job_cancelled_error(&job.job_id));
            }
            match commit_item(state, job, &draft, record) {
                Ok(()) => {}
                Err(ItemFailure::Deterministic(error)) => {
                    record_item_failure(state, &job.job_id, &draft, record, error)?;
                }
                Err(ItemFailure::Transient(error)) => return Err(error),
            }
        }
        let conn = state.db.lock();
        encode_import_job_result(&conn, &job.job_id, &draft.draft_id)
    }
}
