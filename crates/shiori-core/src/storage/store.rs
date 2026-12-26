//! Shared transaction helpers for audit, events, outbox, idempotency and
//! settings. All writes run inside the caller's short SQLite transaction.

use std::sync::{Condvar, LazyLock, Mutex};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value};
use shiori_api::{ApiError, ErrorCode};

use crate::process::auth::sha256_hex;

/// Process-wide wake signal for event long-polling. `events.watch` never holds
/// the database lock while waiting; it compares this generation with the one
/// observed before reading so inserts are never missed.
static EVENT_SIGNAL: LazyLock<(Mutex<u64>, Condvar)> =
    LazyLock::new(|| (Mutex::new(0), Condvar::new()));

pub fn event_signal_generation() -> u64 {
    let guard = EVENT_SIGNAL
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard
}

fn notify_event_inserted() {
    notify_event_waiters();
}

/// Wakes every `events.watch` waiter without inserting an event; used by
/// shutdown so long-poll requests leave promptly.
pub fn notify_event_waiters() {
    let mut guard = EVENT_SIGNAL
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = guard.saturating_add(1);
    EVENT_SIGNAL.1.notify_all();
}

/// Waits until the event generation moves away from `observed` or the timeout
/// elapses; returns `true` when an insert woke the waiter.
pub fn wait_for_event_change(observed: u64, timeout: Duration) -> bool {
    let guard = EVENT_SIGNAL
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if *guard != observed {
        return true;
    }
    let (guard, _) = EVENT_SIGNAL
        .1
        .wait_timeout(guard, timeout)
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard != observed
}

pub struct AuditRecord<'a> {
    pub at: &'a str,
    pub principal_kind: Option<&'a str>,
    pub principal_id: Option<&'a str>,
    pub session_id: Option<&'a str>,
    pub adapter: Option<&'a str>,
    pub request_id: Option<&'a str>,
    pub command: &'a str,
    pub resource: Option<&'a str>,
    pub result: &'a str,
    pub error_code: Option<&'a str>,
    pub detail: Value,
}

pub fn insert_audit(conn: &Connection, record: &AuditRecord<'_>) -> rusqlite::Result<()> {
    let detail_json = serde_json::to_string(&record.detail).unwrap_or_else(|_| "{}".to_string());
    conn.execute(
        "INSERT INTO audit_events(
            at, principal_kind, principal_id, session_id, adapter, request_id,
            command, resource, result, error_code, detail_json
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            record.at,
            record.principal_kind,
            record.principal_id,
            record.session_id,
            record.adapter,
            record.request_id,
            record.command,
            record.resource,
            record.result,
            record.error_code,
            detail_json,
        ],
    )?;
    Ok(())
}

pub fn insert_event(
    conn: &Connection,
    event_type: &str,
    at: &str,
    data: &Value,
) -> rusqlite::Result<u64> {
    let data_json = serde_json::to_string(data).unwrap_or_else(|_| "{}".to_string());
    conn.execute(
        "INSERT INTO events(event_type, at, data_json) VALUES (?1, ?2, ?3)",
        params![event_type, at, data_json],
    )?;
    let seq = conn.last_insert_rowid().max(0) as u64;
    // Persisting the latest issued seq keeps cursor semantics stable if older
    // events are later pruned from the log.
    conn.execute(
        "INSERT INTO settings(key, value) VALUES ('event_latest_seq', ?1)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![seq.to_string()],
    )?;
    notify_event_inserted();
    Ok(seq)
}

pub fn insert_outbox(
    conn: &Connection,
    kind: &str,
    payload: &Value,
    at: &str,
) -> rusqlite::Result<i64> {
    let payload_json = serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_string());
    conn.execute(
        "INSERT INTO outbox(kind, payload_json, created_at) VALUES (?1, ?2, ?3)",
        params![kind, payload_json, at],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn canonical_json(value: &Value) -> String {
    fn normalize(value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                let mut sorted = Map::new();
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                for key in keys {
                    sorted.insert(key.clone(), normalize(&map[key]));
                }
                Value::Object(sorted)
            }
            Value::Array(items) => Value::Array(items.iter().map(normalize).collect()),
            other => other.clone(),
        }
    }
    serde_json::to_string(&normalize(value)).unwrap_or_else(|_| "null".to_string())
}

pub fn params_hash(params: &Value) -> String {
    sha256_hex(canonical_json(params))
}

/// Returns a stored idempotent result when the key matches; conflicts when the
/// same key was used with different parameters; treats expired records as new.
pub fn check_idempotency(
    conn: &Connection,
    principal: &str,
    method: &str,
    key: &str,
    params_hash: &str,
    now_epoch: i64,
) -> Result<Option<Value>, ApiError> {
    let row: Option<(String, String, i64)> = crate::storage::db::map_db(
        "idempotency lookup",
        conn.query_row(
            "SELECT params_hash, result_json, expires_epoch
             FROM idempotency
             WHERE principal = ?1 AND method = ?2 AND idempotency_key = ?3",
            params![principal, method, key],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional(),
    )?;
    let Some((stored_hash, result_json, expires_epoch)) = row else {
        return Ok(None);
    };
    if expires_epoch <= now_epoch {
        crate::storage::db::map_db(
            "idempotency expiration",
            conn.execute(
                "DELETE FROM idempotency
                 WHERE principal = ?1 AND method = ?2 AND idempotency_key = ?3",
                params![principal, method, key],
            ),
        )?;
        return Ok(None);
    }
    if stored_hash != params_hash {
        return Err(ApiError::new(
            ErrorCode::Conflict,
            "idempotency key was reused with different parameters",
        )
        .with_detail("reason", "idempotency_key_reused_with_different_params"));
    }
    let result: Value = serde_json::from_str(&result_json)
        .map_err(|error| crate::storage::db::internal_error("idempotency result decode", error))?;
    Ok(Some(result))
}

#[allow(clippy::too_many_arguments)]
pub fn record_idempotency(
    conn: &Connection,
    principal: &str,
    method: &str,
    key: &str,
    params_hash: &str,
    result: &Value,
    created_at: &str,
    expires_epoch: i64,
) -> Result<(), ApiError> {
    let result_json = serde_json::to_string(result)
        .map_err(|error| crate::storage::db::internal_error("idempotency result encode", error))?;
    crate::storage::db::map_db(
        "idempotency record",
        conn.execute(
            "INSERT INTO idempotency(
                principal, method, idempotency_key, params_hash, result_json,
                created_at, expires_epoch
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(principal, method, idempotency_key) DO UPDATE SET
                params_hash = excluded.params_hash,
                result_json = excluded.result_json,
                created_at = excluded.created_at,
                expires_epoch = excluded.expires_epoch",
            params![
                principal,
                method,
                key,
                params_hash,
                result_json,
                created_at,
                expires_epoch
            ],
        ),
    )?;
    Ok(())
}

pub fn get_setting(conn: &Connection, key: &str) -> Result<Option<String>, ApiError> {
    crate::storage::db::map_db(
        "settings read",
        conn.query_row(
            "SELECT value FROM settings WHERE key = ?1",
            params![key],
            |row| row.get::<_, String>(0),
        )
        .optional(),
    )
}

pub fn index_generation(conn: &Connection) -> Result<u64, ApiError> {
    Ok(get_setting(conn, "index_generation")?
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0))
}

pub fn bump_index_generation(conn: &Connection) -> Result<u64, ApiError> {
    let current = get_setting(conn, "index_generation")?
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    let next = current.saturating_add(1);
    crate::storage::db::map_db(
        "index generation update",
        conn.execute(
            "INSERT INTO settings(key, value) VALUES ('index_generation', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![next.to_string()],
        ),
    )?;
    Ok(next)
}

pub fn bump_access_generation(conn: &Connection) -> Result<u64, ApiError> {
    let current = get_setting(conn, "access_generation")?
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    let next = current.saturating_add(1);
    crate::storage::db::map_db(
        "access generation update",
        conn.execute(
            "INSERT INTO settings(key, value) VALUES ('access_generation', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![next.to_string()],
        ),
    )?;
    Ok(next)
}

pub fn access_generation(conn: &Connection) -> Result<u64, ApiError> {
    Ok(get_setting(conn, "access_generation")?
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0))
}

pub fn event_stream_epoch(conn: &Connection) -> Result<u64, ApiError> {
    Ok(get_setting(conn, "event_stream_epoch")?
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0))
}

pub fn bump_event_stream_epoch(conn: &Connection) -> Result<u64, ApiError> {
    let next = event_stream_epoch(conn)?.saturating_add(1);
    set_setting(conn, "event_stream_epoch", &next.to_string())?;
    Ok(next)
}

pub fn set_setting(conn: &Connection, key: &str, value: &str) -> Result<(), ApiError> {
    crate::storage::db::map_db(
        "settings write",
        conn.execute(
            "INSERT INTO settings(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        ),
    )?;
    Ok(())
}

pub fn delete_setting(conn: &Connection, key: &str) -> Result<(), ApiError> {
    crate::storage::db::map_db(
        "settings delete",
        conn.execute("DELETE FROM settings WHERE key = ?1", params![key]),
    )?;
    Ok(())
}
