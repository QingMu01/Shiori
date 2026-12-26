//! Authorized import root management (`admin.import_root.*`).

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use shiori_api::{
    AddImportRootResult, ApiError, ErrorCode, IDEMPOTENCY_RETENTION_SECONDS, ImportRootInfo,
    ListImportRootsResult, RemoveImportRootResult,
};

use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

pub struct ImportRootRow {
    pub root_id: String,
    pub path: String,
    pub label: Option<String>,
    pub added_at: String,
}

impl ImportRootRow {
    pub fn info(&self) -> ImportRootInfo {
        ImportRootInfo {
            root_id: self.root_id.clone(),
            path: self.path.clone(),
            label: self.label.clone(),
            added_at: self.added_at.clone(),
        }
    }
}

pub fn find_root(conn: &Connection, root_id: &str) -> Result<Option<ImportRootRow>, ApiError> {
    crate::storage::db::map_db(
        "import root lookup",
        conn.query_row(
            "SELECT root_id, path, label, added_at FROM import_roots WHERE root_id = ?1",
            params![root_id],
            |row| {
                Ok(ImportRootRow {
                    root_id: row.get(0)?,
                    path: row.get(1)?,
                    label: row.get(2)?,
                    added_at: row.get(3)?,
                })
            },
        )
        .optional(),
    )
}

pub(crate) fn add(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match add_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn add_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.import_root.add";
    crate::process::params::check_known_keys(values, &["path", "label"], "import root add params")?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let path_value = object.get("path").ok_or_else(|| {
        crate::process::params::invalid_params("missing field `path`")
            .with_detail("field", "path")
            .with_detail("reason", "missing_field")
    })?;
    let raw_path = crate::process::params::require_string(path_value, "path", true)?;
    let label = crate::process::params::optional_string(object, "label", true)?.map(str::to_string);

    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);
    if let Some(key) = idempotency_key {
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        if let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
        {
            crate::storage::db::map_db("transaction commit", tx.commit())?;
            return Ok(replayed);
        }
        crate::storage::db::map_db("transaction commit", tx.commit())?;
    }

    let canonical = validate_import_root(
        Path::new(raw_path),
        state.library.root(),
        &state.runtime_dir,
    )?;
    let canonical_text = canonical.to_string_lossy().into_owned();

    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let existing: Option<String> = crate::storage::db::map_db(
        "import root duplicate check",
        tx.query_row(
            "SELECT root_id FROM import_roots WHERE path = ?1",
            params![canonical_text],
            |row| row.get(0),
        )
        .optional(),
    )?;
    if existing.is_some() {
        return Err(
            ApiError::new(ErrorCode::Conflict, "import root already exists")
                .with_detail("reason", "import_root_exists"),
        );
    }
    let root_id = uuid::Uuid::new_v4().to_string();
    crate::storage::db::map_db(
        "import root insert",
        tx.execute(
            "INSERT INTO import_roots(root_id, path, label, added_at) VALUES (?1, ?2, ?3, ?4)",
            params![root_id, canonical_text, label, now_text],
        ),
    )?;
    let resource = format!("import_root:{root_id}");
    crate::storage::store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some(&resource),
            "ok",
            None,
            serde_json::json!({ "path": canonical_text, "label": label }),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    let result = AddImportRootResult {
        root: ImportRootInfo {
            root_id: root_id.clone(),
            path: canonical_text,
            label,
            added_at: now_text.clone(),
        },
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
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
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok(value)
}

/// Validates that a path is an existing readable directory, canonicalizes it
/// and ensures it does not sit inside the library or runtime directory.
pub fn validate_import_root(
    path: &Path,
    library_root: &Path,
    runtime_dir: &Path,
) -> Result<PathBuf, ApiError> {
    let basic_error = || {
        ApiError::new(
            ErrorCode::InvalidRequest,
            "import root must be an absolute existing directory",
        )
        .with_detail("field", "path")
        .with_detail("reason", "not_absolute_or_missing")
    };
    if !path.is_absolute() {
        return Err(basic_error());
    }
    let canonical = fs::canonicalize(path).map_err(|_| basic_error())?;
    let metadata = fs::metadata(&canonical).map_err(|_| basic_error())?;
    if !metadata.is_dir() {
        return Err(basic_error());
    }
    if fs::read_dir(&canonical).is_err() {
        return Err(
            ApiError::new(ErrorCode::InvalidRequest, "import root must be readable")
                .with_detail("field", "path")
                .with_detail("reason", "not_readable"),
        );
    }
    let library_canonical =
        fs::canonicalize(library_root).unwrap_or_else(|_| library_root.to_path_buf());
    let runtime_canonical =
        fs::canonicalize(runtime_dir).unwrap_or_else(|_| runtime_dir.to_path_buf());
    let overlaps =
        |forbidden: &Path| canonical.starts_with(forbidden) || forbidden.starts_with(&canonical);
    if overlaps(&library_canonical) || overlaps(&runtime_canonical) {
        return Err(ApiError::new(
            ErrorCode::InvalidRequest,
            "import root must not be inside, equal to, or contain the library or runtime directory",
        )
        .with_detail("field", "path")
        .with_detail("reason", "path_not_allowed"));
    }
    Ok(canonical)
}

pub fn list(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    match list_inner(state, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn list_inner(state: &CoreState, values: &Value) -> Result<Value, ApiError> {
    crate::process::params::check_known_keys(values, &[], "import root list params")?;
    let roots = {
        let conn = state.db.lock();
        let mut statement = crate::storage::db::map_db(
            "import root list prepare",
            conn.prepare(
                "SELECT root_id, path, label, added_at FROM import_roots
                 ORDER BY added_at ASC, rowid ASC",
            ),
        )?;
        let mapped = statement
            .query_map([], |row| {
                Ok(ImportRootRow {
                    root_id: row.get(0)?,
                    path: row.get(1)?,
                    label: row.get(2)?,
                    added_at: row.get(3)?,
                })
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("import root list query", mapped)?
    };
    let result = ListImportRootsResult {
        roots: roots.iter().map(ImportRootRow::info).collect(),
    };
    serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))
}

pub(crate) fn remove(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match remove_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn remove_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.import_root.remove";
    crate::process::params::check_known_keys(values, &["root_id"], "import root remove params")?;
    let object = values
        .as_object()
        .ok_or_else(|| crate::process::params::invalid_params("params must be an object"))?;
    let root_id_value = object.get("root_id").ok_or_else(|| {
        crate::process::params::invalid_params("missing field `root_id`")
            .with_detail("field", "root_id")
            .with_detail("reason", "missing_field")
    })?;
    let root_id =
        crate::process::params::require_string(root_id_value, "root_id", false)?.to_string();

    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = crate::storage::store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) =
            crate::storage::store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let existing = find_root(&tx, &root_id)?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    crate::storage::db::map_db(
        "import root delete",
        tx.execute(
            "DELETE FROM import_roots WHERE root_id = ?1",
            params![root_id],
        ),
    )?;
    let resource = format!("import_root:{root_id}");
    crate::storage::store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some(&resource),
            "ok",
            None,
            serde_json::json!({ "path": existing.path }),
        ),
    )
    .map_err(|error| crate::storage::db::internal_error("audit insert", error))?;
    let result = RemoveImportRootResult {
        root_id: root_id.clone(),
        removed: true,
    };
    let value = serde_json::to_value(&result)
        .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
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
    crate::process::fault::trigger("response.after_commit_before_send");
    Ok(value)
}
