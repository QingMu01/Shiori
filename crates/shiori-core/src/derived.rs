//! Outbox-driven derived output consumer.
//!
//! The consumer writes deterministic derived outputs (previews, stats and
//! search indexes) under `<library>/derived/` and records them in
//! `derived_outputs`, keyed by source version and processor identity.

use std::fs;
use std::path::Path;

use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, ErrorCode, FrameStructureMode, PreviewBackground, PreviewKind, ProcessingState,
};

use crate::auth::sha256_hex;
use crate::db;
use crate::fault;
use crate::preview::{self, PreviewInput, PreviewSelection};
use crate::processor;
use crate::shutdown::Shutdown;
use crate::state::CoreState;
use crate::store;
use crate::time::now_rfc3339;

const PROCESSOR_ID: &str = "shiori-derived-stats";
const PROCESSOR_VERSION: &str = "1";

struct DerivedOutputFile {
    relative_path: String,
    bytes: Vec<u8>,
    cache_key: String,
    asset_id: Option<String>,
    version_id: Option<String>,
    processor_id: String,
    processor_version: String,
    output_kind: String,
    manifest_json: Option<String>,
}

/// Processes one pending outbox entry outside any database lock. Returns
/// `true` when an entry was handled (or intentionally skipped due to pause).
pub fn process_next(state: &CoreState, shutdown: &Shutdown) -> Result<bool, ApiError> {
    if derived_paused(state)? {
        return Ok(false);
    }
    let pending: Option<(i64, String, String)> = {
        let conn = state.db.lock();
        db::map_db(
            "outbox pending lookup",
            conn.query_row(
                "SELECT id, kind, payload_json FROM outbox
                 WHERE acknowledged_at IS NULL ORDER BY id ASC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional(),
        )?
    };
    let Some((outbox_id, kind, payload_json)) = pending else {
        return Ok(false);
    };
    let payload: Value = serde_json::from_str(&payload_json).unwrap_or(Value::Null);

    // Compute the deterministic derived outputs without holding the DB lock.
    let outputs = match compute_outputs(state, &kind, &payload) {
        Ok(outputs) => outputs,
        Err(error) => {
            record_outbox_failure(state, outbox_id, &kind, &payload, &error)?;
            return Ok(true);
        }
    };

    let delay = fault::derived_delay();
    if !delay.is_zero() && !crate::worker::sleep_interruptible(delay, shutdown) {
        return Ok(false);
    }

    let library_root = state.library.root().to_path_buf();
    for output in &outputs {
        let target = library_root.join(&output.relative_path);
        let write_result = (|| -> Result<(), ApiError> {
            if let Some(parent) = target.parent() {
                create_derived_dir(parent)?;
            }
            crate::fsutil::write_atomic_private(&target, &output.bytes)
                .map_err(|error| db::internal_error("derived output write", error))
        })();
        if let Err(error) = write_result {
            record_outbox_failure(state, outbox_id, &kind, &payload, &error)?;
            return Ok(true);
        }
    }

    // Fault injection point: outputs exist on disk, outbox ack not committed.
    fault::trigger("derived.after_output_write_before_ack");

    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    if derived_paused_conn(&tx)? {
        return Ok(true);
    }
    let acked: Option<Option<String>> = db::map_db(
        "outbox ack lookup",
        tx.query_row(
            "SELECT acknowledged_at FROM outbox WHERE id = ?1",
            params![outbox_id],
            |row| row.get(0),
        )
        .optional(),
    )?;
    if let Some(Some(_)) = acked {
        return Ok(true);
    }
    for output in &outputs {
        let content_sha256 = sha256_hex(&output.bytes);
        db::map_db(
            "derived output upsert",
            tx.execute(
                "INSERT INTO derived_outputs(
                    cache_key, output_kind, asset_id, version_id, processor_id, processor_version,
                    relative_path, content_sha256, generated_at, manifest_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(cache_key) DO UPDATE SET
                    output_kind = excluded.output_kind,
                    relative_path = excluded.relative_path,
                    content_sha256 = excluded.content_sha256,
                    generated_at = excluded.generated_at,
                    manifest_json = COALESCE(excluded.manifest_json, derived_outputs.manifest_json)",
                params![
                    output.cache_key,
                    output.output_kind,
                    output.asset_id,
                    output.version_id,
                    output.processor_id,
                    output.processor_version,
                    output.relative_path,
                    content_sha256,
                    now_text,
                    output.manifest_json,
                ],
            ),
        )?;
    }
    if let Some(asset_id) = payload.get("asset_id").and_then(Value::as_str) {
        crate::search::refresh_search_document_tx(&tx, asset_id, &now_text)?;
    }
    db::map_db(
        "outbox acknowledge",
        tx.execute(
            "UPDATE outbox
             SET acknowledged_at = ?1, attempts = attempts + 1
             WHERE id = ?2 AND acknowledged_at IS NULL",
            params![now_text, outbox_id],
        ),
    )?;
    store::bump_index_generation(&tx)?;
    db::map_db("transaction commit", tx.commit())?;
    Ok(true)
}

const MAX_OUTBOX_ATTEMPTS: i64 = 3;

/// Records a failed outbox computation. The entry is retried a small bounded
/// number of times and then acknowledged so a poison record cannot block the
/// rest of the queue or index reconciliation.
fn record_outbox_failure(
    state: &CoreState,
    outbox_id: i64,
    kind: &str,
    payload: &Value,
    error: &ApiError,
) -> Result<(), ApiError> {
    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = db::map_db("transaction begin", conn.transaction())?;
    let attempts: Option<i64> = db::map_db(
        "outbox attempts read",
        tx.query_row(
            "SELECT attempts FROM outbox WHERE id = ?1 AND acknowledged_at IS NULL",
            params![outbox_id],
            |row| row.get(0),
        )
        .optional(),
    )?;
    let Some(attempts) = attempts else {
        db::map_db("transaction commit", tx.commit())?;
        return Ok(());
    };
    let next_attempts = attempts.saturating_add(1);
    let acknowledge = next_attempts >= MAX_OUTBOX_ATTEMPTS;
    if acknowledge {
        db::map_db(
            "outbox poison acknowledge",
            tx.execute(
                "UPDATE outbox
                 SET attempts = ?1, acknowledged_at = ?2
                 WHERE id = ?3 AND acknowledged_at IS NULL",
                params![next_attempts, now_text, outbox_id],
            ),
        )?;
        if let Some(asset_id) = payload.get("asset_id").and_then(Value::as_str) {
            crate::search::refresh_search_document_tx(&tx, asset_id, &now_text)?;
        }
        store::bump_index_generation(&tx)?;
    } else {
        db::map_db(
            "outbox attempts update",
            tx.execute(
                "UPDATE outbox SET attempts = ?1 WHERE id = ?2 AND acknowledged_at IS NULL",
                params![next_attempts, outbox_id],
            ),
        )?;
    }
    db::map_db("transaction commit", tx.commit())?;
    crate::log::warn(
        "outbox_entry_failed",
        &[
            ("outbox_id", Value::from(outbox_id)),
            ("kind", Value::String(kind.to_string())),
            ("attempts", Value::from(next_attempts)),
            ("acknowledged", Value::Bool(acknowledge)),
            ("error_code", Value::String(error.code.as_str().to_string())),
        ],
    );
    Ok(())
}

pub fn derived_paused(state: &CoreState) -> Result<bool, ApiError> {
    let conn = state.db.lock();
    derived_paused_conn(&conn)
}

pub fn derived_paused_conn(conn: &rusqlite::Connection) -> Result<bool, ApiError> {
    Ok(store::get_setting(conn, "derived_paused")?
        .map(|value| value == "true")
        .unwrap_or(false))
}

fn create_derived_dir(path: &Path) -> Result<(), ApiError> {
    fs::create_dir_all(path).map_err(|error| db::internal_error("derived directory create", error))
}

type Output = (
    String,
    Vec<u8>,
    String,
    Option<String>,
    Option<String>,
    String,
);

fn compute_outputs(
    state: &CoreState,
    kind: &str,
    payload: &Value,
) -> Result<Vec<DerivedOutputFile>, ApiError> {
    match kind {
        "derived.version_stats" => {
            let (relative_path, bytes, cache_key, asset_id, version_id, output_kind) =
                compute_version_stats(state, payload)?;
            Ok(vec![DerivedOutputFile {
                relative_path,
                bytes,
                cache_key,
                asset_id,
                version_id,
                processor_id: PROCESSOR_ID.to_string(),
                processor_version: PROCESSOR_VERSION.to_string(),
                output_kind,
                manifest_json: None,
            }])
        }
        "derived.metadata_stats" => {
            let (relative_path, bytes, cache_key, asset_id, version_id, output_kind) =
                compute_metadata_stats(state, payload)?;
            Ok(vec![DerivedOutputFile {
                relative_path,
                bytes,
                cache_key,
                asset_id,
                version_id,
                processor_id: PROCESSOR_ID.to_string(),
                processor_version: PROCESSOR_VERSION.to_string(),
                output_kind,
                manifest_json: None,
            }])
        }
        "derived.preview" => compute_preview_outputs(state, payload),
        other => {
            let (relative_path, bytes, cache_key, asset_id, version_id, output_kind) =
                compute_generic_stats(other, payload)?;
            Ok(vec![DerivedOutputFile {
                relative_path,
                bytes,
                cache_key,
                asset_id,
                version_id,
                processor_id: PROCESSOR_ID.to_string(),
                processor_version: PROCESSOR_VERSION.to_string(),
                output_kind,
                manifest_json: None,
            }])
        }
    }
}

struct PreviewSourceData {
    asset_id: String,
    version_id: String,
    blob_sha256: String,
    technical_facts: shiori_api::TechnicalFacts,
    frame_map: shiori_api::FrameMapView,
    sequences: Vec<shiori_api::SequenceView>,
    default_sequence: Option<String>,
}

fn load_version_for_preview(
    state: &CoreState,
    version_id: &str,
) -> Result<Option<PreviewSourceData>, ApiError> {
    let conn = state.db.lock();
    let row: Option<(String, String, String)> = db::map_db(
        "derived preview version read",
        conn.query_row(
            "SELECT a.asset_class, a.asset_id, a.lifecycle FROM asset_versions v
             JOIN assets a ON a.asset_id = v.asset_id WHERE v.version_id = ?1",
            params![version_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional(),
    )?;
    let Some((_asset_class, asset_id, lifecycle)) = row else {
        return Ok(None);
    };
    if lifecycle == "purged" {
        return Ok(None);
    }
    let Some(version) = crate::assets::load_version(&conn, version_id)? else {
        return Ok(None);
    };
    let Some(primary) = version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == shiori_api::FileRole::Primary)
    else {
        return Ok(None);
    };
    Ok(Some(PreviewSourceData {
        asset_id,
        version_id: version.version_id,
        blob_sha256: primary.blob_sha256.clone(),
        technical_facts: version.technical_facts,
        frame_map: version.frame_map,
        sequences: version.sequences,
        default_sequence: version.default_sequence,
    }))
}

fn compute_preview_outputs(
    state: &CoreState,
    payload: &Value,
) -> Result<Vec<DerivedOutputFile>, ApiError> {
    let version_id = payload
        .get("version_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let Some(source) = load_version_for_preview(state, &version_id)? else {
        return Ok(Vec::new());
    };
    let pixels = crate::media::decode_blob_png(&crate::blob::blob_path(
        state.library.root(),
        &source.blob_sha256,
    ))?;
    if pixels.width != source.technical_facts.source_width
        || pixels.height != source.technical_facts.source_height
    {
        return Err(ApiError::new(
            ErrorCode::Internal,
            "blob dimensions do not match version technical facts",
        ));
    }
    let mut selections: Vec<(PreviewKind, PreviewSelection)> = Vec::new();
    match source.frame_map.mode {
        FrameStructureMode::Single => {
            let selection = preview::select_frames(
                &source.frame_map,
                &source.sequences,
                source.default_sequence.as_deref(),
                PreviewKind::Frame,
                None,
                None,
                None,
            )?;
            selections.push((PreviewKind::Frame, selection));
        }
        _ => {
            let overlay = preview::select_frames(
                &source.frame_map,
                &source.sequences,
                source.default_sequence.as_deref(),
                PreviewKind::SlotOverlay,
                None,
                None,
                None,
            )?;
            selections.push((PreviewKind::SlotOverlay, overlay));
            if !source.sequences.is_empty() {
                let filmstrip = preview::select_frames(
                    &source.frame_map,
                    &source.sequences,
                    source.default_sequence.as_deref(),
                    PreviewKind::Filmstrip,
                    None,
                    None,
                    None,
                )?;
                selections.push((PreviewKind::Filmstrip, filmstrip));
            }
        }
    }
    let mut outputs = Vec::new();
    for (kind, selection) in selections {
        let processor = processor::selected_processor(kind)?;
        let input = PreviewInput {
            asset_id: source.asset_id.clone(),
            version_id: source.version_id.clone(),
            blob_sha256: source.blob_sha256.clone(),
            source_width: source.technical_facts.source_width,
            source_height: source.technical_facts.source_height,
            kind,
            background: PreviewBackground::Checkerboard,
            sequence: selection.sequence,
            manifest_sequence: selection.manifest_sequence,
            frames: selection.frames,
            columns: selection.columns,
            processor: processor.clone(),
            draft: None,
            source_pixels: &pixels,
        };
        let plan = preview::plan_preview(&input)?;
        let bytes = preview::render_plan_png(&plan, &pixels)?;
        let manifest_json = serde_json::to_string(&plan.manifest)
            .map_err(|error| db::internal_error("preview manifest encode", error))?;
        outputs.push(DerivedOutputFile {
            relative_path: preview::preview_relative_path(&plan.manifest.preview_id),
            bytes,
            cache_key: plan.manifest.preview_id.clone(),
            asset_id: Some(source.asset_id.clone()),
            version_id: Some(source.version_id.clone()),
            processor_id: plan.manifest.processor.id.clone(),
            processor_version: plan.manifest.processor.version.clone(),
            output_kind: "preview".to_string(),
            manifest_json: Some(manifest_json),
        });
    }
    Ok(outputs)
}

/// Whether the background worker has produced default preview outputs for a
/// version (used by search cards' `processing.previews`).
pub fn preview_ready_for_version(
    conn: &rusqlite::Connection,
    version_id: &str,
) -> Result<bool, ApiError> {
    let count: i64 = db::map_db(
        "preview readiness count",
        conn.query_row(
            "SELECT COUNT(*) FROM derived_outputs
             WHERE version_id = ?1 AND output_kind = 'preview'
               AND content_sha256 != ''",
            params![version_id],
            |row| row.get(0),
        ),
    )?;
    Ok(count > 0)
}

/// Internal helper for future search cards: reports preview processing state.
pub fn preview_processing_state(
    conn: &rusqlite::Connection,
    version_id: &str,
) -> Result<ProcessingState, ApiError> {
    if preview_ready_for_version(conn, version_id)? {
        Ok(ProcessingState::Ready)
    } else if derived_paused_conn(conn)? {
        Ok(ProcessingState::Pending)
    } else {
        Ok(ProcessingState::Missing)
    }
}

#[allow(clippy::type_complexity)]
fn compute_version_stats(state: &CoreState, payload: &Value) -> Result<Output, ApiError> {
    let asset_id = payload
        .get("asset_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let version_id = payload
        .get("version_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let row: Option<(
        String,
        String,
        String,
        String,
        String,
        Option<String>,
        String,
    )> = {
        let conn = state.db.lock();
        db::map_db(
            "derived version read",
            conn.query_row(
                "SELECT a.asset_class, v.technical_facts_json, v.frame_map_json,
                        v.sequences_json, v.frame_structure_summary_json, v.default_sequence,
                        v.asset_id
                 FROM asset_versions v JOIN assets a ON a.asset_id = v.asset_id
                 WHERE v.version_id = ?1",
                params![version_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                    ))
                },
            )
            .optional(),
        )?
    };
    let content = if let Some((
        asset_class,
        facts_json,
        frame_map_json,
        _sequences_json,
        summary_json,
        _default_sequence,
        actual_asset_id,
    )) = row
    {
        let facts: Value = serde_json::from_str(&facts_json).unwrap_or(Value::Null);
        let frame_map: Value = serde_json::from_str(&frame_map_json).unwrap_or(Value::Null);
        let summary: Value = serde_json::from_str(&summary_json).unwrap_or(Value::Null);
        let frame_keys: Vec<Value> = frame_map
            .get("frames")
            .and_then(Value::as_array)
            .map(|frames| {
                frames
                    .iter()
                    .filter_map(|frame| frame.get("key").and_then(Value::as_str))
                    .map(|key| Value::String(key.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        json!({
            "asset_id": actual_asset_id,
            "version_id": version_id,
            "asset_class": asset_class,
            "blob_sha256": facts.get("sha256").cloned().unwrap_or(Value::Null),
            "source_width": facts.get("source_width").cloned().unwrap_or(Value::Null),
            "source_height": facts.get("source_height").cloned().unwrap_or(Value::Null),
            "slot_count": summary.get("slot_count").cloned().unwrap_or(Value::Null),
            "empty_slot_count": summary.get("empty_slot_count").cloned().unwrap_or(Value::Null),
            "playback_frame_count": summary.get("playback_frame_count").cloned().unwrap_or(Value::Null),
            "frame_keys": frame_keys,
            "processor": { "id": PROCESSOR_ID, "version": PROCESSOR_VERSION },
        })
    } else {
        json!({
            "asset_id": asset_id,
            "version_id": version_id,
            "missing_version": true,
            "processor": { "id": PROCESSOR_ID, "version": PROCESSOR_VERSION },
        })
    };
    let cache_key = sha256_hex(format!(
        "derived_stats\u{1f}{PROCESSOR_ID}\u{1f}{PROCESSOR_VERSION}\u{1f}version_stats\u{1f}{asset_id}\u{1f}{version_id}"
    ));
    let relative_path = format!("derived/stats/{cache_key}.json");
    let bytes = canonical_bytes(&content);
    Ok((
        relative_path,
        bytes,
        cache_key,
        if asset_id.is_empty() {
            None
        } else {
            Some(asset_id)
        },
        if version_id.is_empty() {
            None
        } else {
            Some(version_id)
        },
        "version_stats".to_string(),
    ))
}

fn compute_metadata_stats(state: &CoreState, payload: &Value) -> Result<Output, ApiError> {
    let asset_id = payload
        .get("asset_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let revision = payload
        .get("metadata_revision")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let content = {
        let conn = state.db.lock();
        let row: Option<(String, i64)> = db::map_db(
            "derived metadata read",
            conn.query_row(
                "SELECT title, metadata_revision FROM assets WHERE asset_id = ?1",
                params![asset_id],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        row.get(1)?,
                    ))
                },
            )
            .optional(),
        )?;
        match row {
            Some((title, revision)) => json!({
                "asset_id": asset_id,
                "metadata_revision": revision,
                "has_title": !title.is_empty(),
                "processor": { "id": PROCESSOR_ID, "version": PROCESSOR_VERSION },
            }),
            None => json!({
                "asset_id": asset_id,
                "metadata_revision": revision,
                "missing_asset": true,
                "processor": { "id": PROCESSOR_ID, "version": PROCESSOR_VERSION },
            }),
        }
    };
    let cache_key = sha256_hex(format!(
        "derived_stats\u{1f}{PROCESSOR_ID}\u{1f}{PROCESSOR_VERSION}\u{1f}metadata_stats\u{1f}{asset_id}\u{1f}{revision}"
    ));
    let relative_path = format!("derived/stats/{cache_key}.json");
    let bytes = canonical_bytes(&content);
    Ok((
        relative_path,
        bytes,
        cache_key,
        if asset_id.is_empty() {
            None
        } else {
            Some(asset_id)
        },
        None,
        "metadata_stats".to_string(),
    ))
}

fn compute_generic_stats(kind: &str, payload: &Value) -> Result<Output, ApiError> {
    let content = json!({
        "kind": kind,
        "payload": payload,
        "processor": { "id": PROCESSOR_ID, "version": PROCESSOR_VERSION },
    });
    let canonical_payload = store::canonical_json(payload);
    let cache_key = sha256_hex(format!(
        "derived_stats\u{1f}{PROCESSOR_ID}\u{1f}{PROCESSOR_VERSION}\u{1f}generic\u{1f}{kind}\u{1f}{canonical_payload}"
    ));
    let relative_path = format!("derived/stats/{cache_key}.json");
    let bytes = canonical_bytes(&content);
    Ok((
        relative_path,
        bytes,
        cache_key,
        None,
        None,
        kind.to_string(),
    ))
}

fn canonical_bytes(value: &Value) -> Vec<u8> {
    let mut bytes = store::canonical_json(value).into_bytes();
    bytes.push(b'\n');
    bytes
}
