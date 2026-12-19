//! Authorized output root management and session output scope
//! (`admin.output_root.*`, contract §8.38).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use shiori_api::{
    AddOutputRootResult, ApiError, ErrorCode, IDEMPOTENCY_RETENTION_SECONDS, ListOutputRootsParams,
    ListOutputRootsResult, OutputRootInfo, OutputScopeResult, RemoveOutputRootResult,
};

use crate::db;
use crate::dispatch::AuthContext;
use crate::fault;
use crate::params;
use crate::sessions;
use crate::state::CoreState;
use crate::store;
use crate::time::{now_epoch, now_rfc3339};

#[derive(Debug, Clone)]
pub struct OutputRootRow {
    pub root_id: String,
    pub path: String,
    pub label: Option<String>,
    pub added_at: String,
}

impl OutputRootRow {
    pub fn info(&self) -> OutputRootInfo {
        OutputRootInfo {
            root_id: self.root_id.clone(),
            path: self.path.clone(),
            label: self.label.clone(),
            added_at: self.added_at.clone(),
        }
    }
}

pub fn find_root(conn: &Connection, root_id: &str) -> Result<Option<OutputRootRow>, ApiError> {
    db::map_db(
        "output root lookup",
        conn.query_row(
            "SELECT root_id, path, label, added_at FROM output_roots WHERE root_id = ?1",
            params![root_id],
            |row| {
                Ok(OutputRootRow {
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

pub fn list_all(conn: &Connection) -> Result<Vec<OutputRootRow>, ApiError> {
    let mut statement = db::map_db(
        "output root list prepare",
        conn.prepare(
            "SELECT root_id, path, label, added_at FROM output_roots
             ORDER BY added_at ASC, root_id ASC",
        ),
    )?;
    let mapped = statement
        .query_map([], |row| {
            Ok(OutputRootRow {
                root_id: row.get(0)?,
                path: row.get(1)?,
                label: row.get(2)?,
                added_at: row.get(3)?,
            })
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    db::map_db("output root list query", mapped)
}

pub fn list_for_session(
    conn: &Connection,
    session_id: &str,
) -> Result<Vec<OutputRootRow>, ApiError> {
    let sql = "SELECT r.root_id, r.path, r.label, r.added_at
               FROM session_output_roots s
               JOIN output_roots r ON r.root_id = s.root_id
               WHERE s.session_id = ?1
               ORDER BY r.added_at ASC, r.root_id ASC";
    let mut statement = db::map_db("session output root list prepare", conn.prepare(sql))?;
    let mapped = statement
        .query_map(params![session_id], |row| {
            Ok(OutputRootRow {
                root_id: row.get(0)?,
                path: row.get(1)?,
                label: row.get(2)?,
                added_at: row.get(3)?,
            })
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    db::map_db("session output root list query", mapped)
}

pub fn session_output_root_ids(
    conn: &Connection,
    session_id: &str,
) -> Result<Vec<String>, ApiError> {
    Ok(list_for_session(conn, session_id)?
        .into_iter()
        .map(|root| root.root_id)
        .collect())
}

pub fn is_granted(conn: &Connection, session_id: &str, root_id: &str) -> Result<bool, ApiError> {
    let found: Option<i64> = db::map_db(
        "session output grant lookup",
        conn.query_row(
            "SELECT 1 FROM session_output_roots WHERE session_id = ?1 AND root_id = ?2",
            params![session_id, root_id],
            |row| row.get(0),
        )
        .optional(),
    )?;
    Ok(found.is_some())
}

fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

/// Validates an output root path per contract §8.38.
pub fn validate_output_root(
    path: &Path,
    library_root: &Path,
    runtime_dir: &Path,
) -> Result<PathBuf, ApiError> {
    let not_abs_or_missing = || {
        invalid(
            "output root must be an absolute existing directory",
            "path",
            "not_absolute_or_missing",
        )
    };
    if !path.is_absolute() {
        return Err(not_abs_or_missing());
    }
    let symlink_meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(_) => return Err(not_abs_or_missing()),
    };
    if symlink_meta.file_type().is_symlink() {
        return Err(invalid(
            "output root must not be a symbolic link",
            "path",
            "path_not_allowed",
        ));
    }
    if !symlink_meta.is_dir() {
        return Err(invalid(
            "output root must be a directory",
            "path",
            "not_directory",
        ));
    }
    let canonical = fs::canonicalize(path).map_err(|_| not_abs_or_missing())?;
    let metadata = fs::metadata(&canonical).map_err(|_| not_abs_or_missing())?;
    if !metadata.is_dir() {
        return Err(invalid(
            "output root must be a directory",
            "path",
            "not_directory",
        ));
    }
    // A canonical directory with no parent is a filesystem root.
    if canonical.parent().is_none() {
        return Err(invalid(
            "output root must not be a filesystem root",
            "path",
            "path_not_allowed",
        ));
    }
    let library_canonical =
        fs::canonicalize(library_root).unwrap_or_else(|_| library_root.to_path_buf());
    let runtime_canonical =
        fs::canonicalize(runtime_dir).unwrap_or_else(|_| runtime_dir.to_path_buf());
    let overlaps = |forbidden: &Path| {
        canonical == forbidden
            || canonical.starts_with(forbidden)
            || forbidden.starts_with(&canonical)
    };
    if overlaps(&library_canonical) || overlaps(&runtime_canonical) {
        return Err(invalid(
            "output root must not be inside, equal to, or contain the library or runtime directory",
            "path",
            "path_not_allowed",
        ));
    }
    write_probe(&canonical)?;
    Ok(canonical)
}

fn write_probe(dir: &Path) -> Result<(), ApiError> {
    let probe_path = dir.join(format!(
        ".shiori-write-probe-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let result = (|| -> std::io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&probe_path)?;
        file.write_all(b"shiori-output-root-probe")?;
        file.sync_all()?;
        drop(file);
        fs::remove_file(&probe_path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&probe_path);
        return Err(invalid(
            "output root directory is not writable",
            "path",
            "not_writable",
        ));
    }
    Ok(())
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
    const METHOD: &str = "admin.output_root.add";
    params::check_known_keys(values, &["path", "label"], "output root add params")?;
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    let path_value = object.get("path").ok_or_else(|| {
        params::invalid_params("missing field `path`")
            .with_detail("field", "path")
            .with_detail("reason", "missing_field")
    })?;
    let raw_path = params::require_string(path_value, "path", false)?;
    let label = match object.get("label") {
        None => None,
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() || trimmed.chars().count() > 128 {
                return Err(invalid(
                    "label must be 1 to 128 characters after trimming",
                    "label",
                    "invalid_value",
                ));
            }
            Some(trimmed.to_string())
        }
        Some(_) => {
            return Err(invalid("label must be a string", "label", "invalid_type"));
        }
    };

    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);
    if let Some(key) = idempotency_key {
        let mut conn = state.db.lock();
        let tx = db::map_db("transaction begin", conn.transaction())?;
        if let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
        {
            db::map_db("transaction commit", tx.commit())?;
            return Ok(replayed);
        }
        db::map_db("transaction commit", tx.commit())?;
    }

    let canonical = validate_output_root(
        Path::new(raw_path),
        state.library.root(),
        &state.runtime_dir,
    )?;
    let canonical_text = canonical.to_string_lossy().into_owned();

    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let value = add_in_tx(
        &tx,
        auth,
        &canonical_text,
        label.as_deref(),
        request_id,
        &now_text,
        None,
    )?;
    if let Some(key) = idempotency_key {
        store::record_idempotency(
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
    fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    fault::trigger("response.after_commit_before_send");
    Ok(value)
}

/// Registers a validated canonical output root inside the caller's
/// transaction and writes its audit/event.
pub(crate) fn add_in_tx(
    conn: &Connection,
    auth: &AuthContext,
    canonical_text: &str,
    label: Option<&str>,
    request_id: &str,
    now_text: &str,
    approval_id: Option<&str>,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.output_root.add";
    let existing: Option<String> = db::map_db(
        "output root duplicate check",
        conn.query_row(
            "SELECT root_id FROM output_roots WHERE path = ?1",
            params![canonical_text],
            |row| row.get(0),
        )
        .optional(),
    )?;
    if let Some(existing_id) = existing {
        return Err(
            ApiError::new(ErrorCode::Conflict, "output root already exists")
                .with_detail("reason", "output_root_exists")
                .with_detail("root_id", existing_id),
        );
    }
    let root_id = uuid::Uuid::new_v4().to_string();
    let principal_json = serde_json::to_string(&auth.principal())
        .map_err(|error| db::internal_error("principal encode", error))?;
    db::map_db(
        "output root insert",
        conn.execute(
            "INSERT INTO output_roots(root_id, path, label, added_at, created_by_json)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![root_id, canonical_text, label, now_text, principal_json],
        ),
    )?;
    let resource = format!("output_root:{root_id}");
    let mut detail = Map::new();
    detail.insert(
        "path".to_string(),
        Value::String(canonical_text.to_string()),
    );
    if let Some(label) = label {
        detail.insert("label".to_string(), Value::String(label.to_string()));
    }
    if let Some(approval_id) = approval_id {
        detail.insert(
            "approval_id".to_string(),
            Value::String(approval_id.to_string()),
        );
    }
    store::insert_audit(
        conn,
        &auth.audit_record(
            now_text,
            request_id,
            METHOD,
            Some(&resource),
            "ok",
            None,
            Value::Object(detail),
        ),
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    let mut event_data = Map::new();
    event_data.insert("root_id".to_string(), Value::String(root_id.clone()));
    if let Some(label) = label {
        event_data.insert("label".to_string(), Value::String(label.to_string()));
    }
    store::insert_event(
        conn,
        "output_root.added",
        now_text,
        &Value::Object(event_data),
    )
    .map_err(|error| db::internal_error("event insert", error))?;
    let result = AddOutputRootResult {
        root: OutputRootInfo {
            root_id,
            path: canonical_text.to_string(),
            label: label.map(str::to_string),
            added_at: now_text.to_string(),
        },
    };
    serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
}

/// Removes an output root and its grants inside the caller's transaction.
pub(crate) fn remove_in_tx(
    conn: &Connection,
    auth: &AuthContext,
    root_id: &str,
    request_id: &str,
    now_text: &str,
    approval_id: Option<&str>,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.output_root.remove";
    let existing = find_root(conn, root_id)?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    let affected_sessions: Vec<String> = {
        let mut statement = db::map_db(
            "output root granted sessions prepare",
            conn.prepare(
                "SELECT session_id FROM session_output_roots WHERE root_id = ?1
                 ORDER BY session_id ASC",
            ),
        )?;
        let rows = statement
            .query_map(params![root_id], |row| row.get::<_, String>(0))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        db::map_db("output root granted sessions query", rows)?
    };
    db::map_db(
        "session output roots delete",
        conn.execute(
            "DELETE FROM session_output_roots WHERE root_id = ?1",
            params![root_id],
        ),
    )?;
    db::map_db(
        "output root delete",
        conn.execute(
            "DELETE FROM output_roots WHERE root_id = ?1",
            params![root_id],
        ),
    )?;
    store::insert_event(
        conn,
        "output_root.removed",
        now_text,
        &json!({ "root_id": root_id }),
    )
    .map_err(|error| db::internal_error("event insert", error))?;
    for session_id in &affected_sessions {
        let remaining = session_output_root_ids(conn, session_id)?;
        store::insert_event(
            conn,
            "session.output_scope_changed",
            now_text,
            &json!({
                "session_id": session_id,
                "output_root_id": root_id,
                "action": "revoked",
                "output_root_ids": remaining,
            }),
        )
        .map_err(|error| db::internal_error("event insert", error))?;
    }
    let resource = format!("output_root:{root_id}");
    let mut detail = Map::new();
    detail.insert("root_id".to_string(), Value::String(root_id.to_string()));
    detail.insert("path".to_string(), Value::String(existing.path));
    detail.insert(
        "revoked_session_ids".to_string(),
        Value::Array(affected_sessions.into_iter().map(Value::String).collect()),
    );
    if let Some(approval_id) = approval_id {
        detail.insert(
            "approval_id".to_string(),
            Value::String(approval_id.to_string()),
        );
    }
    store::insert_audit(
        conn,
        &auth.audit_record(
            now_text,
            request_id,
            METHOD,
            Some(&resource),
            "ok",
            None,
            Value::Object(detail),
        ),
    )
    .map_err(|error| db::internal_error("audit insert", error))?;
    let result = RemoveOutputRootResult {
        root_id: root_id.to_string(),
        removed: true,
    };
    serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
}

/// Grants or revokes an output root inside the caller's transaction.
#[allow(clippy::too_many_arguments)]
pub(crate) fn grant_or_revoke_in_tx(
    conn: &Connection,
    auth: &AuthContext,
    session_id: &str,
    root_id: &str,
    grant: bool,
    request_id: &str,
    now_text: &str,
    approval_id: Option<&str>,
) -> Result<Value, ApiError> {
    let method = if grant {
        "admin.output_root.grant"
    } else {
        "admin.output_root.revoke"
    };
    let session_row = sessions::find_session_by_id(conn, session_id)?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    if session_row.revoked_at.is_some() {
        return Err(ApiError::new(ErrorCode::Conflict, "session is revoked")
            .with_detail("reason", "session_revoked"));
    }
    find_root(conn, root_id)?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    let already = is_granted(conn, session_id, root_id)?;
    let changed = if grant && !already {
        let principal_json = serde_json::to_string(&auth.principal())
            .map_err(|error| db::internal_error("principal encode", error))?;
        db::map_db(
            "session output root insert",
            conn.execute(
                "INSERT INTO session_output_roots(session_id, root_id, granted_at, granted_by_json)
                 VALUES (?1, ?2, ?3, ?4)",
                params![session_id, root_id, now_text, principal_json],
            ),
        )?;
        true
    } else if !grant && already {
        db::map_db(
            "session output root delete",
            conn.execute(
                "DELETE FROM session_output_roots WHERE session_id = ?1 AND root_id = ?2",
                params![session_id, root_id],
            ),
        )?;
        true
    } else {
        false
    };
    let output_root_ids = session_output_root_ids(conn, session_id)?;
    if changed {
        let action = if grant { "granted" } else { "revoked" };
        let resource = format!("session:{session_id}");
        let mut detail = Map::new();
        detail.insert("root_id".to_string(), Value::String(root_id.to_string()));
        if let Some(approval_id) = approval_id {
            detail.insert(
                "approval_id".to_string(),
                Value::String(approval_id.to_string()),
            );
        }
        store::insert_audit(
            conn,
            &auth.audit_record(
                now_text,
                request_id,
                method,
                Some(&resource),
                "ok",
                None,
                Value::Object(detail),
            ),
        )
        .map_err(|error| db::internal_error("audit insert", error))?;
        store::insert_event(
            conn,
            "session.output_scope_changed",
            now_text,
            &json!({
                "session_id": session_id,
                "output_root_id": root_id,
                "action": action,
                "output_root_ids": output_root_ids,
            }),
        )
        .map_err(|error| db::internal_error("event insert", error))?;
    }
    let result = OutputScopeResult {
        session_id: session_id.to_string(),
        output_root_ids,
    };
    serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
}

pub(crate) fn list(state: &CoreState, values: &Value) -> (Result<Value, ApiError>, bool) {
    match list_inner(state, values) {
        Ok(value) => (Ok(value), false),
        Err(error) => (Err(error), false),
    }
}

fn list_inner(state: &CoreState, values: &Value) -> Result<Value, ApiError> {
    params::check_known_keys(values, &["session_id"], "output root list params")?;
    if let Some(value) = values.get("session_id")
        && value.as_str().is_none()
    {
        return Err(invalid(
            "session_id must be a string",
            "session_id",
            "invalid_type",
        ));
    }
    let parsed: ListOutputRootsParams = params::deserialize(values)?;
    let roots = {
        let conn = state.db.lock();
        match parsed.session_id.as_deref() {
            Some(session_id) => {
                if sessions::find_session_by_id(&conn, session_id)?.is_none() {
                    return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
                }
                list_for_session(&conn, session_id)?
            }
            None => list_all(&conn)?,
        }
    };
    let result = ListOutputRootsResult {
        roots: roots.iter().map(OutputRootRow::info).collect(),
    };
    serde_json::to_value(&result).map_err(|error| db::internal_error("result encode", error))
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
    const METHOD: &str = "admin.output_root.remove";
    params::check_known_keys(values, &["root_id"], "output root remove params")?;
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    let root_id_value = object.get("root_id").ok_or_else(|| {
        params::invalid_params("missing field `root_id`")
            .with_detail("field", "root_id")
            .with_detail("reason", "missing_field")
    })?;
    let root_id = params::require_string(root_id_value, "root_id", false)?.to_string();

    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, METHOD, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let value = remove_in_tx(&tx, auth, &root_id, request_id, &now_text, None)?;
    if let Some(key) = idempotency_key {
        store::record_idempotency(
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
    fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    fault::trigger("response.after_commit_before_send");
    Ok(value)
}

pub(crate) fn grant_or_revoke(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
    grant: bool,
) -> (Result<Value, ApiError>, bool) {
    match grant_or_revoke_inner(state, auth, values, idempotency_key, request_id, grant) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn grant_or_revoke_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
    grant: bool,
) -> Result<Value, ApiError> {
    let method = if grant {
        "admin.output_root.grant"
    } else {
        "admin.output_root.revoke"
    };
    params::check_known_keys(
        values,
        &["session_id", "root_id"],
        "output root scope params",
    )?;
    let object = values
        .as_object()
        .ok_or_else(|| params::invalid_params("params must be an object"))?;
    let session_id_value = object.get("session_id").ok_or_else(|| {
        params::invalid_params("missing field `session_id`")
            .with_detail("field", "session_id")
            .with_detail("reason", "missing_field")
    })?;
    let session_id = params::require_string(session_id_value, "session_id", false)?.to_string();
    let root_id_value = object.get("root_id").ok_or_else(|| {
        params::invalid_params("missing field `root_id`")
            .with_detail("field", "root_id")
            .with_detail("reason", "missing_field")
    })?;
    let root_id = params::require_string(root_id_value, "root_id", false)?.to_string();

    let now = now_epoch();
    let now_text = now_rfc3339();
    let principal = auth.idempotency_principal();
    let hash = store::params_hash(values);
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if let Some(key) = idempotency_key
        && let Some(replayed) = store::check_idempotency(&tx, &principal, method, key, &hash, now)?
    {
        db::map_db("transaction commit", tx.commit())?;
        return Ok(replayed);
    }
    let value = grant_or_revoke_in_tx(
        &tx,
        auth,
        &session_id,
        &root_id,
        grant,
        request_id,
        &now_text,
        None,
    )?;
    if let Some(key) = idempotency_key {
        store::record_idempotency(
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
    fault::trigger("tx.after_authority_writes_before_commit");
    db::map_db("transaction commit", tx.commit())?;
    drop(conn);
    fault::trigger("response.after_commit_before_send");
    Ok(value)
}
