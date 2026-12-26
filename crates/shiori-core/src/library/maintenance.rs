//! Maintenance commands: garbage collection, retention purges and the
//! derived-processing pause switch.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use rusqlite::{Connection, params};
use serde_json::Value;
use shiori_api::{
    ApiError, DerivedMaintenanceResult, ErrorCode, GcParams, GcResult,
    IDEMPOTENCY_RETENTION_SECONDS, IndexMaintenanceResult, RebuildIndexParams, RebuildIndexResult,
    RebuildIndexScope,
};

use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

fn gc_command_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn rebuild_command_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn setting_is_true(conn: &Connection, key: &str) -> Result<bool, ApiError> {
    Ok(crate::storage::store::get_setting(conn, key)?
        .map(|value| value == "true")
        .unwrap_or(false))
}

pub(crate) struct GcOutcome {
    pub removed_hashes: Vec<String>,
    pub removed_bytes: u64,
    pub removed_tmp_files: u64,
    pub removed_export_staging: u64,
}

#[derive(Clone, Copy)]
enum MaintenanceSwitch {
    Derived,
    Index,
}

impl MaintenanceSwitch {
    fn setting_key(self) -> &'static str {
        match self {
            MaintenanceSwitch::Derived => "derived_paused",
            MaintenanceSwitch::Index => "index_paused",
        }
    }

    fn method(self, paused: bool) -> &'static str {
        match (self, paused) {
            (MaintenanceSwitch::Derived, true) => "admin.maintenance.pause_derived",
            (MaintenanceSwitch::Derived, false) => "admin.maintenance.resume_derived",
            (MaintenanceSwitch::Index, true) => "admin.maintenance.pause_index",
            (MaintenanceSwitch::Index, false) => "admin.maintenance.resume_index",
        }
    }

    fn resource(self) -> &'static str {
        match self {
            MaintenanceSwitch::Derived => "maintenance:derived",
            MaintenanceSwitch::Index => "maintenance:index",
        }
    }

    fn result(self, paused: bool) -> Result<Value, ApiError> {
        match self {
            MaintenanceSwitch::Derived => {
                let result = DerivedMaintenanceResult {
                    derived_paused: paused,
                };
                serde_json::to_value(&result)
                    .map_err(|error| crate::storage::db::internal_error("result encode", error))
            }
            MaintenanceSwitch::Index => {
                let result = IndexMaintenanceResult {
                    index_paused: paused,
                };
                serde_json::to_value(&result)
                    .map_err(|error| crate::storage::db::internal_error("result encode", error))
            }
        }
    }
}

pub(crate) fn pause_or_resume(
    state: &CoreState,
    auth: &AuthContext,
    paused: bool,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    pause_or_resume_switch(
        state,
        auth,
        MaintenanceSwitch::Derived,
        paused,
        values,
        idempotency_key,
        request_id,
    )
}

pub(crate) fn pause_or_resume_index(
    state: &CoreState,
    auth: &AuthContext,
    paused: bool,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    pause_or_resume_switch(
        state,
        auth,
        MaintenanceSwitch::Index,
        paused,
        values,
        idempotency_key,
        request_id,
    )
}

fn pause_or_resume_switch(
    state: &CoreState,
    auth: &AuthContext,
    switch: MaintenanceSwitch,
    paused: bool,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match pause_or_resume_switch_inner(
        state,
        auth,
        switch,
        paused,
        values,
        idempotency_key,
        request_id,
    ) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn pause_or_resume_switch_inner(
    state: &CoreState,
    auth: &AuthContext,
    switch: MaintenanceSwitch,
    paused: bool,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    let method = switch.method(paused);
    crate::process::params::check_known_keys(values, &[], "maintenance params")?;
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, method, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    crate::storage::store::set_setting(
        &tx,
        switch.setting_key(),
        if paused { "true" } else { "false" },
    )?;
    let detail = match switch {
        MaintenanceSwitch::Derived => serde_json::json!({ "derived_paused": paused }),
        MaintenanceSwitch::Index => serde_json::json!({ "index_paused": paused }),
    };
    crate::storage::store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            method,
            Some(switch.resource()),
            "ok",
            None,
            detail,
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    let value = switch.result(paused)?;
    if let Some(key) = idempotency_key {
        crate::storage::store::record_idempotency(
            &tx,
            &principal,
            method,
            key,
            &hash,
            &value,
            &now_text,
            now + IDEMPOTENCY_RETENTION_SECONDS as i64,
        )?;
    }
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    if matches!(switch, MaintenanceSwitch::Derived) {
        crate::analysis::mark_analysis_dirty();
    }
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok(value)
}

pub(crate) fn rebuild_index(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match rebuild_index_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn rebuild_index_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.maintenance.rebuild_index";
    crate::process::params::check_known_keys(values, &["scope"], "rebuild index params")?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let scope = match object.get("scope") {
        None => RebuildIndexScope::All,
        Some(Value::String(text)) => match text.as_str() {
            "all" => RebuildIndexScope::All,
            "search" => RebuildIndexScope::Search,
            _ => {
                return Err(
                    crate::process::params::invalid_params("unsupported rebuild scope")
                        .with_detail("field", "scope")
                        .with_detail("reason", "invalid_value"),
                );
            }
        },
        Some(_) => {
            return Err(
                crate::process::params::invalid_params("scope must be a string")
                    .with_detail("field", "scope")
                    .with_detail("reason", "invalid_type"),
            );
        }
    };
    let _: RebuildIndexParams = crate::process::params::deserialize(values)?;

    let _lock = rebuild_command_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);

    {
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        if let Some(key) = idempotency_key
            && let Some(replayed) =
                crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
        {
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            return Ok(replayed);
        }
        let derived_paused = setting_is_true(&tx, "derived_paused")?;
        let index_paused = setting_is_true(&tx, "index_paused")?;
        if derived_paused {
            return Err(
                ApiError::new(ErrorCode::Conflict, "derived processing is paused")
                    .with_detail("reason", "derived_paused"),
            );
        }
        if index_paused {
            return Err(
                ApiError::new(ErrorCode::Conflict, "index processing is paused")
                    .with_detail("reason", "index_paused"),
            );
        }
        drop(tx);
    }

    // Repair missing derived content profiles/units from authoritative
    // packages before rebuilding search documents so content indexing is
    // restored as well (parsing runs outside any database lock).
    crate::content::repair_missing_content(state)?;
    let preview_cache_files = collect_preview_cache_files(state.library.root());
    let removed_preview_files = preview_cache_files.len() as u64;

    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    if setting_is_true(&tx, "derived_paused")? {
        return Err(
            ApiError::new(ErrorCode::Conflict, "derived processing is paused")
                .with_detail("reason", "derived_paused"),
        );
    }
    if setting_is_true(&tx, "index_paused")? {
        return Err(
            ApiError::new(ErrorCode::Conflict, "index processing is paused")
                .with_detail("reason", "index_paused"),
        );
    }
    let cleared_search_documents = crate::storage::db::map_db(
        "rebuild clear search documents",
        tx.execute("DELETE FROM search_documents", []),
    )? as u64;
    let cleared_derived_outputs = crate::storage::db::map_db(
        "rebuild clear derived outputs",
        tx.execute("DELETE FROM derived_outputs", []),
    )? as u64;
    let cleared_outbox_entries = crate::storage::db::map_db(
        "rebuild clear outbox",
        tx.execute("DELETE FROM outbox WHERE kind LIKE 'derived.%'", []),
    )? as u64;
    let (cleared_analysis_units, cleared_analysis_results, cleared_analysis_vectors) =
        if matches!(scope, RebuildIndexScope::All) {
            let units = crate::storage::db::map_db(
                "rebuild clear analysis units",
                tx.execute("DELETE FROM analysis_units", []),
            )? as u64;
            let results = crate::storage::db::map_db(
                "rebuild clear analysis results",
                tx.execute("DELETE FROM analysis_results", []),
            )? as u64;
            let vectors = crate::storage::db::map_db(
                "rebuild clear analysis vectors",
                tx.execute("DELETE FROM analysis_vectors", []),
            )? as u64;
            // Analysis-derived timed content units and media index state are
            // derived too; dropping them lets the worker's missing-media-index
            // repair re-run probing, sampling and indexing from the source.
            crate::storage::db::map_db(
                "rebuild clear timed analysis units",
                tx.execute(
                    "DELETE FROM content_units
                     WHERE unit_kind IN ('transcript_segment', 'ocr_frame')",
                    [],
                ),
            )?;
            crate::storage::db::map_db(
                "rebuild clear media index state",
                tx.execute("DELETE FROM media_index_state", []),
            )?;
            crate::storage::db::map_db(
                "rebuild clear media checkpoints",
                tx.execute("DELETE FROM media_checkpoints", []),
            )?;
            crate::storage::db::map_db(
                "rebuild clear media frames",
                tx.execute("DELETE FROM media_frames", []),
            )?;
            (units, results, vectors)
        } else {
            (0, 0, 0)
        };
    let active_versions: Vec<(String, String)> = {
        let mut statement = crate::storage::db::map_db(
            "rebuild active versions prepare",
            tx.prepare(
                "SELECT asset_id, current_version_id FROM assets
                 WHERE lifecycle = 'active' AND current_version_id IS NOT NULL
                 ORDER BY asset_id ASC",
            ),
        )?;
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("rebuild active versions query", rows)?
    };
    let mut scheduled_version_stats = 0u64;
    let mut scheduled_previews = 0u64;
    for (asset_id, version_id) in &active_versions {
        crate::storage::store::insert_outbox(
            &tx,
            "derived.version_stats",
            &serde_json::json!({ "asset_id": asset_id, "version_id": version_id }),
            &now_text,
        )
        .map_err(|error| crate::storage::db::internal_error("outbox insert", error))?;
        scheduled_version_stats += 1;
        crate::storage::store::insert_outbox(
            &tx,
            "derived.preview",
            &serde_json::json!({ "asset_id": asset_id, "version_id": version_id }),
            &now_text,
        )
        .map_err(|error| crate::storage::db::internal_error("outbox insert", error))?;
        scheduled_previews += 1;
    }
    crate::storage::store::set_setting(&tx, "search_documents_reconcile", "true")?;
    let index_generation = crate::storage::store::bump_index_generation(&tx)?;
    let result = RebuildIndexResult {
        scope: scope.as_str().to_string(),
        cleared_search_documents,
        cleared_derived_outputs,
        cleared_outbox_entries,
        removed_preview_files,
        cleared_analysis_units,
        cleared_analysis_results,
        cleared_analysis_vectors,
        scheduled_version_stats,
        scheduled_previews,
        search_documents_reconcile: true,
        index_generation,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
    let detail = value.clone();
    crate::storage::store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some("maintenance:index"),
            "ok",
            None,
            detail,
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    if let Some(key) = idempotency_key {
        crate::storage::store::record_idempotency(
            &tx,
            &principal,
            METHOD,
            key,
            &hash,
            &value,
            &now_text,
            now + IDEMPOTENCY_RETENTION_SECONDS as i64,
        )?;
    }
    crate::process::fault::trigger("tx.after_authority_writes_before_commit");
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    // File removal happens outside the database transaction and only after
    // the committed metadata clear so a failed transaction leaves caches in
    // place.
    for path in &preview_cache_files {
        let _ = fs::remove_file(path);
    }
    let vectors_dir = state.library.root().join("derived").join("vectors");
    remove_regular_files_recursive(&vectors_dir);
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok(value)
}

fn collect_preview_cache_files(library_root: &Path) -> Vec<PathBuf> {
    let derived = library_root.join("derived");
    let mut paths = Vec::new();
    let previews_dir = derived.join("previews");
    if let Ok(entries) = fs::read_dir(&previews_dir) {
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() || !file_type.is_file() {
                continue;
            }
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if !name.starts_with("pv_") {
                // Draft preview caches (dpv_*) belong to import drafts and are
                // preserved by index rebuilds.
                continue;
            }
            paths.push(entry.path());
        }
    }
    // Committed thumbnail variants are derived preview caches too; they live
    // under `derived/previews/thumbs/<preview_id>_<max_size>.png` and must be
    // cleared by index rebuilds and collected by orphan-cache GC.
    let mut thumb_files = Vec::new();
    collect_files(&previews_dir.join("thumbs"), &mut thumb_files);
    for path in thumb_files {
        let name = path.file_name().and_then(|name| name.to_str());
        if name.is_some_and(|name| name.starts_with("pv_")) {
            paths.push(path);
        }
    }
    for subdir in ["media_frames", "waveforms", "audition"] {
        let mut files = Vec::new();
        collect_files(&derived.join(subdir), &mut files);
        paths.extend(files);
    }
    paths.sort();
    paths
}

fn remove_regular_files_recursive(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            remove_regular_files_recursive(&entry.path());
        } else if file_type.is_file() {
            let _ = fs::remove_file(entry.path());
        }
    }
}

pub(crate) fn gc(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match gc_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn gc_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.maintenance.gc";
    crate::process::params::check_known_keys(values, &["min_age_seconds"], "gc params")?;
    let _: GcParams = crate::process::params::deserialize(values)?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    if object.contains_key("min_age_seconds") && object["min_age_seconds"].as_u64().is_none() {
        return Err(crate::process::params::invalid_params(
            "min_age_seconds must be a non-negative integer",
        )
        .with_detail("field", "min_age_seconds")
        .with_detail("reason", "invalid_type"));
    }
    let min_age_seconds =
        crate::process::params::optional_u64(object, "min_age_seconds")?.unwrap_or(0);

    let _command_guard = gc_command_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);

    // A replayed key returns the original result without rescanning storage.
    {
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        if let Some(key) = idempotency_key
            && let Some(replayed) =
                crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
        {
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            return Ok(replayed);
        }
        drop(tx);
    }

    // Expired trashed assets release their content references before the
    // orphan scan so GC can collect unreferenced blobs in the same command.
    purge_expired_with(state, now, &now_text, Some(auth))?;

    let outcome = gc_physical(state, min_age_seconds)?;
    let removed_hashes = outcome.removed_hashes;
    let removed_bytes = outcome.removed_bytes;
    let removed_tmp_files = outcome.removed_tmp_files;
    let removed_export_staging = outcome.removed_export_staging;

    {
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        for hash in &removed_hashes {
            delete_blob_row_if_unreferenced(&tx, hash)?;
        }
        let result = GcResult {
            removed_blobs: removed_hashes.len() as u64,
            removed_bytes,
            removed_tmp_files,
            removed_blob_hashes: removed_hashes,
            removed_export_staging: (removed_export_staging > 0).then_some(removed_export_staging),
        };
        let value = serde_json::to_value(&result)
            .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
        crate::storage::store::insert_audit(
            &tx,
            &auth.audit_record(
                &now_text,
                request_id,
                METHOD,
                Some("maintenance:gc"),
                "ok",
                None,
                serde_json::json!({
                    "removed_blobs": result.removed_blobs,
                    "removed_bytes": result.removed_bytes,
                    "removed_tmp_files": result.removed_tmp_files,
                    "removed_export_staging": removed_export_staging,
                    "min_age_seconds": min_age_seconds,
                }),
            ),
        )
        .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
        if let Some(key) = idempotency_key {
            let hash = crate::storage::store::params_hash(values);
            crate::storage::store::record_idempotency(
                &tx,
                &principal,
                METHOD,
                key,
                &hash,
                &value,
                &now_text,
                now + IDEMPOTENCY_RETENTION_SECONDS as i64,
            )?;
        }
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        drop(conn);
        crate::process::fault::trigger("response.after_commit_before_send");
        Ok(value)
    }
}

/// Runs the physical GC and records automatic maintenance results. Caller
/// must hold `gc_command_lock` when called from `admin.maintenance.gc`.
fn gc_physical(state: &CoreState, min_age_seconds: u64) -> Result<GcOutcome, ApiError> {
    let library_root = state.library.root().to_path_buf();
    let mut outcome = crate::storage::blob::with_gc_lock(|registry| {
        let referenced: HashSet<String> = {
            let conn = state.db.lock();
            let mut statement = crate::storage::db::map_db(
                "gc reference prepare",
                conn.prepare(
                    "SELECT DISTINCT f.blob_sha256
                     FROM version_file_refs f
                     JOIN asset_versions v ON v.version_id = f.version_id
                     JOIN assets a ON a.asset_id = v.asset_id
                     WHERE a.lifecycle != 'purged'",
                ),
            )?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
            crate::storage::db::map_db("gc reference query", rows)?
                .into_iter()
                .collect()
        };

        let mut removed = Vec::new();
        let mut bytes = 0u64;
        let blobs_dir = library_root.join("blobs");
        let mut blob_files = Vec::new();
        collect_files(&blobs_dir, &mut blob_files);
        for path in blob_files {
            let Some(hash) = crate::storage::blob::hash_from_blob_file(&path) else {
                continue;
            };
            if referenced.contains(&hash)
                || crate::storage::blob::is_blob_protected(registry, &hash)
            {
                continue;
            }
            if file_age_seconds(&path).is_some_and(|age| age >= min_age_seconds) {
                let size = fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
                if fs::remove_file(&path).is_ok() {
                    removed.push(hash);
                    bytes = bytes.saturating_add(size);
                }
            }
        }

        let tmp_dir = library_root.join("tmp");
        let mut tmp_files = Vec::new();
        if let Ok(entries) = fs::read_dir(&tmp_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    tmp_files.push(path);
                }
            }
        }
        let mut removed_tmp = 0u64;
        for path in tmp_files {
            if crate::storage::blob::is_tmp_protected(registry, &path) {
                continue;
            }
            if file_age_seconds(&path).is_some_and(|age| age >= min_age_seconds)
                && fs::remove_file(&path).is_ok()
            {
                removed_tmp += 1;
            }
        }
        removed.sort();
        removed.dedup();
        Ok::<_, ApiError>(GcOutcome {
            removed_hashes: removed,
            removed_bytes: bytes,
            removed_tmp_files: removed_tmp,
            removed_export_staging: 0,
        })
    })?;
    outcome.removed_export_staging = crate::export::cleanup_staging_for_gc(state, min_age_seconds)?;
    cleanup_orphan_derived_cache(state, min_age_seconds)?;
    Ok(outcome)
}

/// Removes derived media/preview cache files that no longer have a matching
/// `derived_outputs` row after their minimum age. Source blobs and packages
/// live outside `derived/` and are never touched here.
fn cleanup_orphan_derived_cache(state: &CoreState, min_age_seconds: u64) -> Result<(), ApiError> {
    let referenced: HashSet<String> = {
        let conn = state.db.lock();
        let mut statement = crate::storage::db::map_db(
            "gc derived reference prepare",
            conn.prepare("SELECT DISTINCT relative_path FROM derived_outputs"),
        )?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("gc derived reference query", rows)?
            .into_iter()
            .map(|path| {
                path.strip_prefix("derived/")
                    .unwrap_or(path.as_str())
                    .to_string()
            })
            .collect()
    };
    let library_root = state.library.root();
    for path in collect_preview_cache_files(library_root) {
        let Ok(relative) = path.strip_prefix(library_root.join("derived")) else {
            continue;
        };
        let relative = relative
            .components()
            .map(|component| component.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        if referenced.contains(&relative) {
            continue;
        }
        if file_age_seconds(&path).is_some_and(|age| age >= min_age_seconds) {
            let _ = fs::remove_file(path);
        }
    }
    Ok(())
}

/// Automatic retention GC used by the background worker. Serializes with
/// explicit GC commands and cleans blob metadata rows after file removal.
pub(crate) fn automatic_gc(state: &CoreState, min_age_seconds: u64) -> Result<GcOutcome, ApiError> {
    let _command_guard = gc_command_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let outcome = gc_physical(state, min_age_seconds)?;
    if !outcome.removed_hashes.is_empty() {
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        for hash in &outcome.removed_hashes {
            delete_blob_row_if_unreferenced(&tx, hash)?;
        }
        crate::storage::db::map_db("transaction commit", tx.commit())?;
    }
    Ok(outcome)
}

/// Purges trashed assets whose 7-day retention window has elapsed. Only the
/// authority records change here; blob files are removed later by GC.
pub fn purge_expired(state: &CoreState) -> Result<usize, ApiError> {
    let now = now_epoch();
    let now_text = now_rfc3339();
    purge_expired_with(state, now, &now_text, None)
}

pub(crate) fn purge_expired_with(
    state: &CoreState,
    now: i64,
    now_text: &str,
    auth: Option<&AuthContext>,
) -> Result<usize, ApiError> {
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    let _ = crate::approvals::expire_due_tx(&tx, now, now_text)?;
    let expired: Vec<String> = {
        let mut statement = crate::storage::db::map_db(
            "purge select prepare",
            tx.prepare(
                "SELECT asset_id FROM assets
                 WHERE lifecycle = 'trashed'
                   AND ((purge_after_epoch IS NOT NULL AND purge_after_epoch <= ?1)
                        OR (purge_after IS NOT NULL AND purge_after <= ?2))
                 ORDER BY asset_id",
            ),
        )?;
        let rows = statement
            .query_map(params![now, now_text], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("purge select", rows)?
    };
    let purge_actor = match auth {
        Some(auth) => auth.event_actor(),
        None => serde_json::json!({
            "principal_kind": "system",
            "principal_id": "retention-policy",
            "session_id": Value::Null,
            "adapter": Value::Null,
        }),
    };
    for asset_id in &expired {
        crate::storage::db::map_db(
            "asset purge update",
            tx.execute(
                "UPDATE assets SET lifecycle = 'purged', updated_at = ?1
                 WHERE asset_id = ?2 AND lifecycle = 'trashed'",
                params![now_text, asset_id],
            ),
        )?;
        // Collection membership does not outlive the asset and, per the
        // lifecycle contract, creates no metadata revision when purged.
        crate::storage::db::map_db(
            "purged asset memberships delete",
            tx.execute(
                "DELETE FROM collection_members WHERE asset_id = ?1",
                params![asset_id],
            ),
        )?;
        let resource = format!("asset:{asset_id}");
        let detail = serde_json::json!({ "lifecycle": "purged", "asset_id": asset_id });
        let audit = match auth {
            Some(auth) => auth.audit_record(
                now_text,
                "",
                "maintenance.purge",
                Some(&resource),
                "ok",
                None,
                detail,
            ),
            None => crate::storage::store::AuditRecord {
                at: now_text,
                principal_kind: Some("system"),
                principal_id: Some("retention-policy"),
                session_id: None,
                adapter: None,
                request_id: None,
                command: "maintenance.purge",
                resource: Some(&resource),
                result: "ok",
                error_code: None,
                detail,
            },
        };
        crate::storage::store::insert_audit(&tx, &audit)
            .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
        crate::storage::store::insert_outbox(
            &tx,
            "derived.lifecycle_stats",
            &serde_json::json!({ "asset_id": asset_id, "lifecycle": "purged" }),
            now_text,
        )
        .map_err(|error| crate::storage::db::internal_error("outbox insert", error))?;
        crate::storage::store::insert_event(
            &tx,
            "asset.purged",
            now_text,
            &serde_json::json!({ "asset_id": asset_id, "actor": purge_actor }),
        )
        .map_err(|error| crate::storage::db::internal_error("event insert", error))?;
    }
    if !expired.is_empty() {
        crate::storage::store::bump_index_generation(&tx)?;
    }
    let draft_preview_paths = crate::import::purge_expired_drafts_tx(&tx, now, now_text)?;
    let purged_uploads = crate::import::upload::purge_uploads_tx(&tx, now, now_text)?;
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    if !draft_preview_paths.is_empty() {
        crate::import::remove_draft_preview_files(state.library.root(), &draft_preview_paths);
    }
    if let Err(error) = crate::import::upload::cleanup_upload_dirs(state, &purged_uploads) {
        crate::process::log::error(
            "upload_cleanup_failed",
            &[("detail", serde_json::Value::String(error.to_string()))],
        );
    }
    Ok(expired.len())
}

/// Deletes a blob metadata row only if no live file reference appeared after
/// the physical GC scan. A concurrent import may have re-placed and committed
/// the same content, in which case its `blobs` row must be kept.
fn delete_blob_row_if_unreferenced(conn: &Connection, sha256: &str) -> Result<usize, ApiError> {
    crate::storage::db::map_db(
        "gc blob metadata delete",
        conn.execute(
            "DELETE FROM blobs
             WHERE sha256 = ?1
               AND NOT EXISTS (
                   SELECT 1
                   FROM version_file_refs f
                   JOIN asset_versions v ON v.version_id = f.version_id
                   JOIN assets a ON a.asset_id = v.asset_id
                   WHERE f.blob_sha256 = ?1
                     AND a.lifecycle != 'purged'
               )",
            params![sha256],
        ),
    )
}

fn collect_files(dir: &Path, output: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(file_type) if file_type.is_dir() => collect_files(&path, output),
            Ok(file_type) if file_type.is_file() => output.push(path),
            _ => {}
        }
    }
}

fn file_age_seconds(path: &Path) -> Option<u64> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    let modified_epoch = modified
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    Some(
        crate::storage::time::now_epoch()
            .saturating_sub(modified_epoch)
            .max(0) as u64,
    )
}

#[cfg(test)]
mod tests {
    use super::delete_blob_row_if_unreferenced;

    use rusqlite::{Connection, params};

    #[test]
    fn blob_metadata_delete_preserves_rows_with_live_references() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut conn = Connection::open(tmp.path().join("catalog.db")).expect("open db");
        crate::storage::db::migrate(&mut conn).expect("migrate");
        let sha = "aa".repeat(32);

        conn.execute(
            "INSERT INTO blobs(sha256, size_bytes, created_at) VALUES (?1, 1, 't')",
            params![sha],
        )
        .expect("insert blob");
        assert_eq!(
            delete_blob_row_if_unreferenced(&conn, &sha).expect("delete orphan row"),
            1
        );
        let remaining: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM blobs WHERE sha256 = ?1",
                params![sha],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 0);

        conn.execute(
            "INSERT INTO blobs(sha256, size_bytes, created_at) VALUES (?1, 1, 't')",
            params![sha],
        )
        .expect("reinsert blob");
        conn.execute_batch(
            "INSERT INTO assets(asset_id, asset_class, lifecycle, created_at, updated_at)
             VALUES ('asset-1', 'static_image', 'active', 't', 't');
             INSERT INTO asset_versions(
                version_id, asset_id, version_number, origin, created_at,
                created_by_json, technical_facts_json, frame_map_json,
                sequences_json, frame_structure_summary_json
             ) VALUES ('version-1', 'asset-1', 1, 'import', 't', '{}', '{}', '{}', '[]', '{}');",
        )
        .expect("insert asset");
        conn.execute(
            "INSERT INTO version_file_refs(
                version_id, role, ordinal, position, name, mime, blob_sha256, size_bytes
             ) VALUES ('version-1', 'primary', 0, 0, 'a.png', 'image/png', ?1, 1)",
            params![sha],
        )
        .expect("insert file ref");
        assert_eq!(
            delete_blob_row_if_unreferenced(&conn, &sha).expect("keep referenced row"),
            0
        );
        let remaining: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM blobs WHERE sha256 = ?1",
                params![sha],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 1, "live reference must keep blobs metadata row");

        conn.execute(
            "UPDATE assets SET lifecycle = 'purged' WHERE asset_id = 'asset-1'",
            [],
        )
        .expect("purge asset");
        assert_eq!(
            delete_blob_row_if_unreferenced(&conn, &sha).expect("delete purged reference"),
            1
        );
    }
}
