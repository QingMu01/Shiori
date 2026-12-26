//! Outbox-driven derived output consumer.
//!
//! The consumer writes deterministic derived outputs (previews, stats and
//! search indexes) under `<library>/derived/` and records them in
//! `derived_outputs`, keyed by source version and processor identity.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, FrameStructureMode, PreviewBackground, PreviewKind, ProcessingState, Rect,
};

use crate::preview::{PreviewInput, PreviewSelection};
use crate::process::auth::sha256_hex;
use crate::process::shutdown::Shutdown;
use crate::process::state::CoreState;
use crate::storage::time::now_rfc3339;

pub(crate) const PROCESSOR_ID: &str = "shiori-derived-stats";
pub(crate) const PROCESSOR_VERSION: &str = "2";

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
        crate::storage::db::map_db(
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

    let delay = crate::process::fault::derived_delay();
    if !delay.is_zero() && !crate::jobs::worker::sleep_interruptible(delay, shutdown) {
        return Ok(false);
    }

    let library_root = state.library.root().to_path_buf();
    for output in &outputs {
        let target = library_root.join(&output.relative_path);
        let write_result = (|| -> Result<(), ApiError> {
            if let Some(parent) = target.parent() {
                create_derived_dir(parent)?;
            }
            crate::storage::fsutil::write_atomic_private(&target, &output.bytes)
                .map_err(|error| crate::storage::db::internal_error("derived output write", error))
        })();
        if let Err(error) = write_result {
            record_outbox_failure(state, outbox_id, &kind, &payload, &error)?;
            return Ok(true);
        }
    }

    // Fault injection point: outputs exist on disk, outbox ack not committed.
    crate::process::fault::trigger("derived.after_output_write_before_ack");

    let now_text = now_rfc3339();
    let mut conn = state.db.lock();
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    if derived_paused_conn(&tx)? {
        return Ok(true);
    }
    let acked: Option<Option<String>> = crate::storage::db::map_db(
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
        crate::storage::db::map_db(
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
    crate::storage::db::map_db(
        "outbox acknowledge",
        tx.execute(
            "UPDATE outbox
             SET acknowledged_at = ?1, attempts = attempts + 1
             WHERE id = ?2 AND acknowledged_at IS NULL",
            params![now_text, outbox_id],
        ),
    )?;
    crate::storage::store::bump_index_generation(&tx)?;
    crate::storage::db::map_db("transaction commit", tx.commit())?;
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
    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
    let attempts: Option<i64> = crate::storage::db::map_db(
        "outbox attempts read",
        tx.query_row(
            "SELECT attempts FROM outbox WHERE id = ?1 AND acknowledged_at IS NULL",
            params![outbox_id],
            |row| row.get(0),
        )
        .optional(),
    )?;
    let Some(attempts) = attempts else {
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        return Ok(());
    };
    let next_attempts = attempts.saturating_add(1);
    let acknowledge = next_attempts >= MAX_OUTBOX_ATTEMPTS;
    if acknowledge {
        crate::storage::db::map_db(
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
        crate::storage::store::bump_index_generation(&tx)?;
    } else {
        crate::storage::db::map_db(
            "outbox attempts update",
            tx.execute(
                "UPDATE outbox SET attempts = ?1 WHERE id = ?2 AND acknowledged_at IS NULL",
                params![next_attempts, outbox_id],
            ),
        )?;
    }
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    crate::process::log::warn(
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

fn setting_true(conn: &rusqlite::Connection, key: &str) -> Result<bool, ApiError> {
    Ok(crate::storage::store::get_setting(conn, key)?
        .map(|value| value == "true")
        .unwrap_or(false))
}

/// Whether derived consumption (outbox, search index rebuild, preview
/// generation) is paused, either by the full derived pause or by the
/// index-only pause.
pub fn derived_paused_conn(conn: &rusqlite::Connection) -> Result<bool, ApiError> {
    Ok(setting_true(conn, "derived_paused")? || setting_true(conn, "index_paused")?)
}

/// Whether analysis provider dispatch is paused. Only the full derived pause
/// blocks analysis; the index-only pause leaves provider calls running.
pub fn analysis_paused_conn(conn: &rusqlite::Connection) -> Result<bool, ApiError> {
    setting_true(conn, "derived_paused")
}

pub fn index_paused_conn(conn: &rusqlite::Connection) -> Result<bool, ApiError> {
    setting_true(conn, "index_paused")
}

/// Enqueues `derived.version_stats` for active current versions whose stats
/// output predates the current processor version or has no derived manifest
/// (for example libraries upgraded from schema v8 with v1 stats rows). No
/// authority rows are modified; the normal outbox consumer performs the work.
pub fn reconcile_version_stats(state: &CoreState) -> Result<bool, ApiError> {
    let mut conn = state.db.lock();
    if derived_paused_conn(&conn)? {
        return Ok(false);
    }
    let missing: Vec<(String, String)> = {
        let mut statement = crate::storage::db::map_db(
            "derived reconcile stats prepare",
            conn.prepare(
                "SELECT a.asset_id, a.current_version_id
                 FROM assets a
                 JOIN asset_versions v ON v.version_id = a.current_version_id
                 WHERE a.lifecycle = 'active' AND a.current_version_id IS NOT NULL
                   AND COALESCE(json_extract(v.frame_map_json, '$.mode'), 'single') != 'none'
                   AND NOT EXISTS (
                     SELECT 1 FROM outbox o
                     WHERE o.acknowledged_at IS NULL
                       AND o.kind = 'derived.version_stats'
                       AND (
                         CASE WHEN json_valid(o.payload_json)
                              THEN json_extract(o.payload_json, '$.version_id')
                         END
                       ) = a.current_version_id
                   )
                   AND NOT EXISTS (
                     SELECT 1 FROM derived_outputs d
                     WHERE d.version_id = a.current_version_id
                       AND d.output_kind = 'version_stats'
                       AND d.processor_id = ?1 AND d.processor_version = ?2
                       AND d.manifest_json IS NOT NULL
                   )
                 ORDER BY a.asset_id ASC",
            ),
        )?;
        let rows = statement
            .query_map(params![PROCESSOR_ID, PROCESSOR_VERSION], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("derived reconcile stats query", rows)?
    };
    if missing.is_empty() {
        return Ok(false);
    }
    let now_text = now_rfc3339();
    let tx = crate::storage::db::map_db("derived reconcile begin", conn.transaction())?;
    for (asset_id, version_id) in missing {
        crate::storage::store::insert_outbox(
            &tx,
            "derived.version_stats",
            &json!({ "asset_id": asset_id, "version_id": version_id }),
            &now_text,
        )
        .map_err(|error| {
            crate::storage::db::internal_error("derived reconcile outbox insert", error)
        })?;
    }
    crate::storage::db::map_db("derived reconcile commit", tx.commit())?;
    Ok(true)
}

/// Enqueues `derived.preview` for active current versions that have no ready
/// preview output and no existing preview outbox row (so poison entries are
/// not retried forever). Used after restores and manual derived cleanup.
pub fn reconcile_previews(state: &CoreState) -> Result<bool, ApiError> {
    let mut conn = state.db.lock();
    if derived_paused_conn(&conn)? {
        return Ok(false);
    }
    let missing: Vec<(String, String)> = {
        let mut statement = crate::storage::db::map_db(
            "preview reconcile active prepare",
            conn.prepare(
                "SELECT a.asset_id, a.current_version_id
                 FROM assets a
                 JOIN asset_versions v ON v.version_id = a.current_version_id
                 WHERE a.lifecycle = 'active' AND a.current_version_id IS NOT NULL
                   AND COALESCE(json_extract(v.frame_map_json, '$.mode'), 'single') != 'none'
                   AND NOT EXISTS (
                     SELECT 1 FROM derived_outputs d
                     WHERE d.version_id = a.current_version_id
                       AND d.output_kind = 'preview'
                       AND d.content_sha256 != '' AND d.manifest_json IS NOT NULL
                   )
                   AND NOT EXISTS (
                     SELECT 1 FROM outbox o
                     WHERE o.kind = 'derived.preview'
                       AND (o.acknowledged_at IS NULL OR o.attempts >= 3)
                       AND (
                         CASE WHEN json_valid(o.payload_json)
                              THEN json_extract(o.payload_json, '$.version_id')
                         END
                       ) = a.current_version_id
                   )
                 ORDER BY a.asset_id ASC",
            ),
        )?;
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("preview reconcile active query", rows)?
    };
    if missing.is_empty() {
        return Ok(false);
    }
    let now_text = now_rfc3339();
    let tx = crate::storage::db::map_db("preview reconcile begin", conn.transaction())?;
    for (asset_id, version_id) in missing {
        crate::storage::store::insert_outbox(
            &tx,
            "derived.preview",
            &json!({ "asset_id": asset_id, "version_id": version_id }),
            &now_text,
        )
        .map_err(|error| {
            crate::storage::db::internal_error("preview reconcile outbox insert", error)
        })?;
    }
    crate::storage::db::map_db("preview reconcile commit", tx.commit())?;
    Ok(true)
}

fn create_derived_dir(path: &Path) -> Result<(), ApiError> {
    fs::create_dir_all(path)
        .map_err(|error| crate::storage::db::internal_error("derived directory create", error))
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
        "derived.version_stats" => Ok(vec![compute_version_stats(state, payload)?]),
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
        "derived.search_document" => Ok(Vec::new()),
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

fn load_version_for_preview(
    state: &CoreState,
    version_id: &str,
) -> Result<Option<crate::assets::VersionRow>, ApiError> {
    let conn = state.db.lock();
    let lifecycle: Option<String> = crate::storage::db::map_db(
        "derived preview lifecycle read",
        conn.query_row(
            "SELECT a.lifecycle FROM asset_versions v
             JOIN assets a ON a.asset_id = v.asset_id WHERE v.version_id = ?1",
            params![version_id],
            |row| row.get(0),
        )
        .optional(),
    )?;
    let Some(lifecycle) = lifecycle else {
        return Ok(None);
    };
    if lifecycle == "purged" {
        return Ok(None);
    }
    let Some(version) = crate::assets::load_version(&conn, version_id)? else {
        return Ok(None);
    };
    if !version
        .file_refs
        .iter()
        .any(|file_ref| file_ref.role == shiori_api::FileRole::Primary)
    {
        return Ok(None);
    }
    Ok(Some(version))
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
    let Some(version) = load_version_for_preview(state, &version_id)? else {
        return Ok(Vec::new());
    };
    if version.frame_map.mode == FrameStructureMode::None || version.frame_map.frames.is_empty() {
        return Ok(Vec::new());
    }
    let files = crate::preview::load_version_preview_files(state.library.root(), &version)?;
    let mut selections: Vec<(PreviewKind, PreviewSelection)> = Vec::new();
    match version.frame_map.mode {
        FrameStructureMode::Single => {
            let selection = crate::preview::select_frames(
                &version.frame_map,
                &version.sequences,
                version.default_sequence.as_deref(),
                PreviewKind::Frame,
                None,
                None,
                None,
            )?;
            selections.push((PreviewKind::Frame, selection));
        }
        _ => {
            let overlay = crate::preview::select_frames(
                &version.frame_map,
                &version.sequences,
                version.default_sequence.as_deref(),
                PreviewKind::SlotOverlay,
                None,
                None,
                None,
            )?;
            selections.push((PreviewKind::SlotOverlay, overlay));
            if !version.sequences.is_empty() {
                let filmstrip = crate::preview::select_frames(
                    &version.frame_map,
                    &version.sequences,
                    version.default_sequence.as_deref(),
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
        let processor = crate::preview::processor::selected_processor(kind)?;
        let input = PreviewInput {
            asset_id: version.asset_id.clone(),
            version_id: version.version_id.clone(),
            kind,
            background: PreviewBackground::Checkerboard,
            sequence: selection.sequence,
            manifest_sequence: selection.manifest_sequence,
            frames: selection.frames,
            columns: selection.columns,
            processor: processor.clone(),
            draft: None,
            files: &files,
        };
        let plan = crate::preview::plan_preview(&input)?;
        let bytes = crate::preview::render_plan_png(&plan, &files)?;
        let manifest_json = serde_json::to_string(&plan.manifest).map_err(|error| {
            crate::storage::db::internal_error("preview manifest encode", error)
        })?;
        outputs.push(DerivedOutputFile {
            relative_path: crate::preview::preview_relative_path(&plan.manifest.preview_id),
            bytes,
            cache_key: plan.manifest.preview_id.clone(),
            asset_id: Some(version.asset_id.clone()),
            version_id: Some(version.version_id.clone()),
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
    let count: i64 = crate::storage::db::map_db(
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

/// Batched `preview_processing_state` for a page of search cards: one
/// `derived_outputs` query per chunk covers every requested version.
pub(crate) fn preview_processing_states(
    conn: &rusqlite::Connection,
    version_ids: &[String],
    derived_paused: bool,
) -> Result<HashMap<String, ProcessingState>, ApiError> {
    let mut ready = HashSet::new();
    for chunk in version_ids.chunks(500) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT DISTINCT version_id FROM derived_outputs
             WHERE output_kind = 'preview' AND content_sha256 != ''
               AND version_id IN ({placeholders})"
        );
        let mut statement =
            crate::storage::db::map_db("preview readiness batch prepare", conn.prepare(&sql))?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(chunk.iter()), |row| {
                row.get::<_, String>(0)
            })
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        for version_id in crate::storage::db::map_db("preview readiness batch query", rows)? {
            ready.insert(version_id);
        }
    }
    let fallback = if derived_paused {
        ProcessingState::Pending
    } else {
        ProcessingState::Missing
    };
    Ok(version_ids
        .iter()
        .map(|version_id| {
            let state = if ready.contains(version_id) {
                ProcessingState::Ready
            } else {
                fallback
            };
            (version_id.clone(), state)
        })
        .collect())
}

fn round4(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(default)]
pub(crate) struct StageFrames {
    pub(crate) start_frame: Option<String>,
    pub(crate) peak_frame: Option<String>,
    pub(crate) fade_frame: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(default)]
pub(crate) struct FrameFeatureMetrics {
    pub(crate) frame_key: String,
    pub(crate) transparent_ratio: f64,
    pub(crate) brightness: f64,
    pub(crate) dominant_colors: Vec<String>,
    pub(crate) contour_ratio: f64,
    pub(crate) visible_pixels: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) subject_bbox: Option<Rect>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(default)]
pub(crate) struct DerivedFeatures {
    pub(crate) transparency_ratio: f64,
    pub(crate) brightness: f64,
    pub(crate) dominant_colors: Vec<String>,
    pub(crate) contour_ratio: f64,
    pub(crate) motion_direction: String,
    pub(crate) representative_frame: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) subject_bbox: Option<Rect>,
    pub(crate) stage_frames: StageFrames,
    pub(crate) frames: Vec<FrameFeatureMetrics>,
}

fn decode_derived_features(raw: &str) -> Option<DerivedFeatures> {
    let value = serde_json::from_str::<Value>(raw).ok()?;
    let derived = value.get("derived")?;
    serde_json::from_value::<DerivedFeatures>(derived.clone()).ok()
}

/// Loads the latest `version_stats` derived features for every active current
/// version in one query, grouping by version and keeping the same
/// `ORDER BY generated_at DESC, cache_key DESC` priority as the per-version
/// lookup.
pub(crate) fn load_active_derived_features(
    conn: &rusqlite::Connection,
) -> Result<HashMap<String, DerivedFeatures>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "active derived features prepare",
        conn.prepare(
            "SELECT d.version_id, d.manifest_json
             FROM derived_outputs d
             JOIN assets a ON a.current_version_id = d.version_id
             WHERE a.lifecycle = 'active' AND a.current_version_id IS NOT NULL
               AND d.output_kind = 'version_stats'
               AND d.processor_id = ?1 AND d.processor_version = ?2
               AND d.manifest_json IS NOT NULL
             ORDER BY d.version_id ASC, d.generated_at DESC, d.cache_key DESC",
        ),
    )?;
    let rows = statement
        .query_map(params![PROCESSOR_ID, PROCESSOR_VERSION], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let mut features_by_version: HashMap<String, DerivedFeatures> = HashMap::new();
    let mut seen_versions = HashSet::new();
    for (version_id, manifest_json) in
        crate::storage::db::map_db("active derived features query", rows)?
    {
        if !seen_versions.insert(version_id.clone()) {
            continue;
        }
        if let Some(derived) = decode_derived_features(&manifest_json) {
            features_by_version.insert(version_id, derived);
        }
    }
    Ok(features_by_version)
}

fn classify_color(r: u8, g: u8, b: u8) -> &'static str {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let sat = max.saturating_sub(min);
    if max < 48 {
        return "black";
    }
    if sat < 32 {
        return if max > 200 {
            "white"
        } else if max > 96 {
            "gray"
        } else {
            "black"
        };
    }
    if r >= g && r >= b {
        if g > b.saturating_add(32) {
            if g > 160 { "yellow" } else { "orange" }
        } else if b > g.saturating_add(32) {
            "magenta"
        } else {
            "red"
        }
    } else if g >= r && g >= b {
        if b > r.saturating_add(32) {
            "cyan"
        } else if r > b.saturating_add(32) {
            "yellow"
        } else {
            "green"
        }
    } else if r > g.saturating_add(32) {
        "purple"
    } else if g > r.saturating_add(32) {
        "cyan"
    } else {
        "blue"
    }
}

fn frame_feature_metrics(
    frame_key: &str,
    rgba: &[u8],
    width: u32,
    height: u32,
) -> FrameFeatureMetrics {
    let total = (width as usize).saturating_mul(height as usize);
    if total == 0 || rgba.len() < total * 4 {
        return FrameFeatureMetrics {
            frame_key: frame_key.to_string(),
            transparent_ratio: 0.0,
            brightness: 0.0,
            dominant_colors: Vec::new(),
            contour_ratio: 0.0,
            visible_pixels: 0,
            subject_bbox: None,
        };
    }
    let pixel = |x: usize, y: usize| -> (u8, u8, u8, u8) {
        let index = (y * width as usize + x) * 4;
        (
            rgba[index],
            rgba[index + 1],
            rgba[index + 2],
            rgba[index + 3],
        )
    };
    let mut transparent_pixels = 0usize;
    let mut visible_pixels = 0u32;
    let mut luminance_sum = 0.0f64;
    let mut color_counts: std::collections::BTreeMap<&'static str, u32> =
        std::collections::BTreeMap::new();
    let mut boundary_pixels = 0u32;
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    for y in 0..height as usize {
        for x in 0..width as usize {
            let (r, g, b, a) = pixel(x, y);
            if a < 255 {
                transparent_pixels += 1;
            }
            if a == 0 {
                continue;
            }
            visible_pixels += 1;
            luminance_sum += 0.299 * r as f64 + 0.587 * g as f64 + 0.114 * b as f64;
            *color_counts.entry(classify_color(r, g, b)).or_insert(0) += 1;
            let x32 = x as u32;
            let y32 = y as u32;
            min_x = min_x.min(x32);
            min_y = min_y.min(y32);
            max_x = max_x.max(x32);
            max_y = max_y.max(y32);
            let mut edge = x == 0 || y == 0 || x + 1 == width as usize || y + 1 == height as usize;
            if !edge {
                let neighbors = [
                    pixel(x - 1, y),
                    pixel(x + 1, y),
                    pixel(x, y - 1),
                    pixel(x, y + 1),
                ];
                for (nr, ng, nb, na) in neighbors {
                    if na == 0 {
                        edge = true;
                        break;
                    }
                    let lum_here = 0.299 * r as f64 + 0.587 * g as f64 + 0.114 * b as f64;
                    let lum_there = 0.299 * nr as f64 + 0.587 * ng as f64 + 0.114 * nb as f64;
                    if (lum_here - lum_there).abs() > 48.0 {
                        edge = true;
                        break;
                    }
                }
            }
            if edge {
                boundary_pixels += 1;
            }
        }
    }
    let mut colors: Vec<(&'static str, u32)> = color_counts.into_iter().collect();
    colors.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(right.0)));
    let dominant_colors = colors
        .into_iter()
        .take(3)
        .map(|(name, _)| name.to_string())
        .collect();
    FrameFeatureMetrics {
        frame_key: frame_key.to_string(),
        transparent_ratio: round4(transparent_pixels as f64 / total as f64),
        brightness: round4(if visible_pixels > 0 {
            luminance_sum / (visible_pixels as f64 * 255.0)
        } else {
            0.0
        }),
        dominant_colors,
        contour_ratio: round4(if visible_pixels > 0 {
            boundary_pixels as f64 / visible_pixels as f64
        } else {
            0.0
        }),
        visible_pixels,
        subject_bbox: if visible_pixels > 0 {
            Some(Rect {
                x: min_x,
                y: min_y,
                width: max_x - min_x + 1,
                height: max_y - min_y + 1,
            })
        } else {
            None
        },
    }
}

fn compute_derived_features(
    state: &CoreState,
    version: &crate::assets::VersionRow,
) -> Option<Value> {
    let files = crate::preview::load_version_preview_files(state.library.root(), version).ok()?;
    let mut frames = Vec::new();
    for frame in &version.frame_map.frames {
        if frame.empty {
            continue;
        }
        let file = files.iter().find(|file| {
            file.info.role == frame.source_file && file.info.ordinal == frame.source_file_ordinal
        })?;
        let display = frame.frame_size();
        let canvas = crate::preview::processor::compose_frame_pixels(
            &file.pixels.rgba,
            file.pixels.width,
            file.pixels.height,
            frame.rect,
            frame.rotated.unwrap_or(false),
            frame.trim,
            display.width,
            display.height,
        )
        .ok()?;
        let metrics = frame_feature_metrics(&frame.key, &canvas, display.width, display.height);
        frames.push(metrics);
    }
    let sequence = version
        .default_sequence
        .as_deref()
        .and_then(|name| version.sequences.iter().find(|seq| seq.name == name))
        .or_else(|| version.sequences.first());
    let mut derived = DerivedFeatures {
        frames,
        ..Default::default()
    };
    derived.select_sequence(sequence.map(|seq| seq.frames.as_slice()));
    serde_json::to_value(derived).ok()
}

impl DerivedFeatures {
    // Alternate sequences can share every slot while reversing the motion and stage order.
    pub(crate) fn select_sequence(&mut self, playback: Option<&[String]>) {
        let ordered: Vec<_> = match playback {
            Some(keys) => {
                let by_key: std::collections::HashMap<_, _> = self
                    .frames
                    .iter()
                    .map(|frame| (&frame.frame_key, frame))
                    .collect();
                keys.iter()
                    .filter_map(|key| by_key.get(key).copied())
                    .collect()
            }
            None => self.frames.iter().collect(),
        };
        let mut seen = HashSet::new();
        let mut transparency_sum = 0.0f64;
        let mut brightness_sum = 0.0f64;
        let mut contour_sum = 0.0f64;
        let mut aggregate_colors: std::collections::BTreeMap<String, u32> =
            std::collections::BTreeMap::new();
        let mut representative: Option<String> = None;
        let mut representative_visible = 0u32;
        for metrics in &ordered {
            if !seen.insert(&metrics.frame_key) {
                continue;
            }
            transparency_sum += metrics.transparent_ratio;
            brightness_sum += metrics.brightness;
            contour_sum += metrics.contour_ratio;
            for color in &metrics.dominant_colors {
                *aggregate_colors.entry(color.clone()).or_insert(0) += 1;
            }
            if metrics.visible_pixels > representative_visible {
                representative_visible = metrics.visible_pixels;
                representative = Some(metrics.frame_key.clone());
            }
        }
        let count = seen.len().max(1) as f64;
        let mut colors: Vec<(String, u32)> = aggregate_colors.into_iter().collect();
        colors.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
        let dominant_colors: Vec<String> =
            colors.into_iter().take(3).map(|(name, _)| name).collect();
        let motion_direction = {
            let mut first: Option<(f64, f64)> = None;
            let mut last: Option<(f64, f64)> = None;
            for metrics in &ordered {
                let Some(bbox) = metrics.subject_bbox else {
                    continue;
                };
                let cx = bbox.x as f64 + bbox.width as f64 / 2.0;
                let cy = bbox.y as f64 + bbox.height as f64 / 2.0;
                if first.is_none() {
                    first = Some((cx, cy));
                }
                last = Some((cx, cy));
            }
            match (first, last) {
                (Some((fx, fy)), Some((lx, ly))) => {
                    let dx = lx - fx;
                    let dy = ly - fy;
                    if dx.abs() < 0.5 && dy.abs() < 0.5 {
                        "none".to_string()
                    } else if dy.abs() >= dx.abs() {
                        if dy < 0.0 {
                            "up".to_string()
                        } else {
                            "down".to_string()
                        }
                    } else if dx > 0.0 {
                        "right".to_string()
                    } else {
                        "left".to_string()
                    }
                }
                _ => "none".to_string(),
            }
        };
        self.transparency_ratio = round4(transparency_sum / count);
        self.brightness = round4(brightness_sum / count);
        self.contour_ratio = round4(contour_sum / count);
        self.dominant_colors = dominant_colors;
        self.motion_direction = motion_direction;
        self.subject_bbox = ordered
            .iter()
            .find(|frame| Some(&frame.frame_key) == representative.as_ref())
            .and_then(|frame| frame.subject_bbox);
        self.stage_frames = StageFrames {
            start_frame: ordered.first().map(|frame| frame.frame_key.clone()),
            peak_frame: representative.clone(),
            fade_frame: ordered.last().map(|frame| frame.frame_key.clone()),
        };
        self.representative_frame = representative;
    }
}

#[allow(clippy::type_complexity)]
fn compute_version_stats(
    state: &CoreState,
    payload: &Value,
) -> Result<DerivedOutputFile, ApiError> {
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
        crate::storage::db::map_db(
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
        let version = {
            let conn = state.db.lock();
            crate::assets::load_version(&conn, &version_id)?
        };
        let derived = version
            .as_ref()
            .and_then(|version| compute_derived_features(state, version));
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
        let mut content = json!({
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
        });
        if let Some(derived) = derived
            && let Some(object) = content.as_object_mut()
        {
            object.insert("derived".to_string(), derived);
        }
        content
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
    let manifest_json = serde_json::to_string(&content).map_err(|error| {
        crate::storage::db::internal_error("version stats manifest encode", error)
    })?;
    Ok(DerivedOutputFile {
        relative_path,
        bytes,
        cache_key,
        asset_id: if asset_id.is_empty() {
            None
        } else {
            Some(asset_id)
        },
        version_id: if version_id.is_empty() {
            None
        } else {
            Some(version_id)
        },
        processor_id: PROCESSOR_ID.to_string(),
        processor_version: PROCESSOR_VERSION.to_string(),
        output_kind: "version_stats".to_string(),
        manifest_json: Some(manifest_json),
    })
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
        let row: Option<(String, i64)> = crate::storage::db::map_db(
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
    let canonical_payload = crate::storage::store::canonical_json(payload);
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
    let mut bytes = crate::storage::store::canonical_json(value).into_bytes();
    bytes.push(b'\n');
    bytes
}
