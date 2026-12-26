//! Phase 5.2B timed media index: sidecar/embedded subtitles, storyboard/OCR
//! frame sampling, waveform summaries, checkpointed long-running stages and
//! the `media_index` job runner.
//!
//! External tools and file I/O always run outside database locks; database
//! work is limited to short claim/upsert transactions so progress is
//! resumable after interruption or cooperative cancellation.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use shiori_api::{
    ApiError, AssetClass, ContentParseState, ContentWarning, ErrorCode, FileRole,
    IDEMPOTENCY_RETENTION_SECONDS, JobKind, JobOwnerKind, MediaIndexCheckpointView,
    MediaIndexJobResult, MediaIndexStageResult, MediaIndexStatusView, MediaIndexSubmitParams,
    MediaIndexSubmitResult, TimedTrackKind, TimedTrackView,
};

use crate::assets::{self, AssetRow, VersionRow};
use crate::content::tools::{self, MediaTools};
use crate::content::{self, PackageFile, ParsedUnit, TimedUnitInput, warning_with};
use crate::jobs::{ClaimedJob, JobRunner, NewJob};
use crate::process::auth::sha256_hex;
use crate::process::dispatch::AuthContext;
use crate::process::state::CoreState;
use crate::storage::time::{now_epoch, now_rfc3339};

pub const MEDIA_INDEX_PROCESSOR_ID: &str = "shiori-media-index";
pub const MEDIA_INDEX_PROCESSOR_VERSION: &str = "1";

const MAX_SAMPLE_FRAMES: usize = 24;
const FRAME_CHUNK: usize = 8;
const MAX_SIDECAR_BYTES: u64 = 16 * 1024 * 1024;
const WAVEFORM_BUCKETS: usize = 64;
const WAVEFORM_WINDOW_MS: u64 = 30_000;

pub fn register_default_runner() {
    crate::jobs::register_runner(Arc::new(MediaIndexRunner));
}

struct MediaIndexRunner;

impl JobRunner for MediaIndexRunner {
    fn kind(&self) -> &'static str {
        "media_index"
    }

    fn run(&self, state: &CoreState, job: &ClaimedJob) -> Result<Value, ApiError> {
        let result = run_media_index(state, job)?;
        serde_json::to_value(shiori_api::JobResult::MediaIndex(result))
            .map_err(|error| crate::storage::db::internal_error("media index result encode", error))
    }
}

fn invalid(message: impl Into<String>, field: &str, reason: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidRequest, message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

fn primary_sha(version: &VersionRow) -> Option<String> {
    version
        .file_refs
        .iter()
        .find(|file_ref| file_ref.role == FileRole::Primary)
        .map(|file_ref| file_ref.blob_sha256.clone())
}

fn checkpoint_key(version_id: &str, stage: &str, track_id: Option<&str>) -> String {
    format!("{}:{}:{}", version_id, stage, track_id.unwrap_or(""))
}

#[derive(Debug, Clone)]
struct CheckpointState {
    view: MediaIndexCheckpointView,
}

fn load_checkpoint(
    conn: &Connection,
    version_id: &str,
    stage: &str,
    track_id: Option<&str>,
) -> Result<Option<CheckpointState>, ApiError> {
    let key = checkpoint_key(version_id, stage, track_id);
    let row = crate::storage::db::map_db(
        "media checkpoint lookup",
        conn.query_row(
            "SELECT checkpoint_key, track_id, stage, range_start_ms, range_end_ms,
                    status, cursor_json, output_digest, updated_at
             FROM media_checkpoints WHERE checkpoint_key = ?1",
            params![key],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, String>(8)?,
                ))
            },
        )
        .optional(),
    )?;
    let Some((
        key,
        track,
        stage,
        range_start,
        range_end,
        status,
        cursor_json,
        output_digest,
        updated_at,
    )) = row
    else {
        return Ok(None);
    };
    let cursor: Value = serde_json::from_str(&cursor_json).unwrap_or(json!({}));
    Ok(Some(CheckpointState {
        view: MediaIndexCheckpointView {
            checkpoint_key: key,
            track_id: track,
            stage,
            range_start_ms: range_start.map(|value| value.max(0) as u64),
            range_end_ms: range_end.map(|value| value.max(0) as u64),
            status,
            cursor,
            output_digest,
            updated_at,
        },
    }))
}

#[allow(clippy::too_many_arguments)]
fn save_checkpoint(
    conn: &Connection,
    version_id: &str,
    stage: &str,
    track_id: Option<&str>,
    range_start_ms: Option<u64>,
    range_end_ms: Option<u64>,
    status: &str,
    cursor: &Value,
    output_digest: Option<&str>,
    now_text: &str,
) -> Result<(), ApiError> {
    let key = checkpoint_key(version_id, stage, track_id);
    crate::storage::db::map_db(
        "media checkpoint upsert",
        conn.execute(
            "INSERT INTO media_checkpoints(
                checkpoint_key, version_id, track_id, stage, range_start_ms, range_end_ms,
                status, cursor_json, output_digest, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(checkpoint_key) DO UPDATE SET
                version_id = excluded.version_id,
                track_id = excluded.track_id,
                stage = excluded.stage,
                range_start_ms = excluded.range_start_ms,
                range_end_ms = excluded.range_end_ms,
                status = excluded.status,
                cursor_json = excluded.cursor_json,
                output_digest = excluded.output_digest,
                updated_at = excluded.updated_at",
            params![
                key,
                version_id,
                track_id,
                stage,
                range_start_ms.map(|value| value as i64),
                range_end_ms.map(|value| value as i64),
                status,
                crate::storage::store::canonical_json(cursor),
                output_digest,
                now_text,
            ],
        ),
    )?;
    Ok(())
}

pub(crate) fn load_checkpoints(
    conn: &Connection,
    version_id: &str,
) -> Result<Vec<MediaIndexCheckpointView>, ApiError> {
    let mut statement = crate::storage::db::map_db(
        "media checkpoints prepare",
        conn.prepare(
            "SELECT checkpoint_key, track_id, stage, range_start_ms, range_end_ms,
                    status, cursor_json, output_digest, updated_at
             FROM media_checkpoints WHERE version_id = ?1
             ORDER BY stage ASC, track_id ASC, checkpoint_key ASC",
        ),
    )?;
    let rows = statement
        .query_map(params![version_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, String>(8)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let rows = crate::storage::db::map_db("media checkpoints query", rows)?;
    Ok(rows
        .into_iter()
        .map(
            |(
                checkpoint_key,
                track_id,
                stage,
                range_start_ms,
                range_end_ms,
                status,
                cursor_json,
                output_digest,
                updated_at,
            )| MediaIndexCheckpointView {
                checkpoint_key,
                track_id,
                stage,
                range_start_ms: range_start_ms.map(|value| value.max(0) as u64),
                range_end_ms: range_end_ms.map(|value| value.max(0) as u64),
                status,
                cursor: serde_json::from_str(&cursor_json).unwrap_or(json!({})),
                output_digest,
                updated_at,
            },
        )
        .collect())
}

pub(crate) fn load_media_index_state(
    conn: &Connection,
    version_id: &str,
) -> Result<Option<MediaIndexStatusView>, ApiError> {
    let row = crate::storage::db::map_db(
        "media index state lookup",
        conn.query_row(
            "SELECT version_id, asset_id, source_digest, status, statistics_json,
                    warnings_json, tools_json, job_id, updated_at
             FROM media_index_state WHERE version_id = ?1",
            params![version_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, String>(8)?,
                ))
            },
        )
        .optional(),
    )?;
    let Some((
        version_id,
        asset_id,
        source_digest,
        status,
        statistics_json,
        warnings_json,
        tools_json,
        job_id,
        updated_at,
    )) = row
    else {
        return Ok(None);
    };
    let checkpoints = load_checkpoints(conn, &version_id)?;
    Ok(Some(MediaIndexStatusView {
        version_id,
        asset_id: asset_id.unwrap_or_default(),
        status,
        source_digest,
        job_id,
        statistics: serde_json::from_str(&statistics_json).unwrap_or(json!({})),
        warnings: serde_json::from_str(&warnings_json).unwrap_or_default(),
        tools: serde_json::from_str(&tools_json).unwrap_or_default(),
        updated_at,
        checkpoints,
    }))
}

// ---------------------------------------------------------------------------
// Enqueue / admin submit
// ---------------------------------------------------------------------------

fn active_media_index_job(
    conn: &Connection,
    asset_id: &str,
    version_id: &str,
) -> Result<Option<(String, String)>, ApiError> {
    crate::storage::db::map_db(
        "media index active job lookup",
        conn.query_row(
            "SELECT job_id, status FROM jobs
             WHERE kind = 'media_index' AND status IN ('queued', 'running')
               AND json_extract(payload_json, '$.asset_id') = ?1
               AND json_extract(payload_json, '$.version_id') = ?2
             ORDER BY created_at ASC, job_id ASC LIMIT 1",
            params![asset_id, version_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional(),
    )
}

/// Clears resumable progress and media-index derived rows for a forced rerun.
/// Callers run this inside the same transaction as job/state changes so a
/// crash cannot leave `done` state without matching checkpoints or outputs.
fn clear_media_index_progress_tx(
    conn: &Connection,
    version_id: &str,
    now_text: &str,
) -> Result<(), ApiError> {
    crate::storage::db::map_db(
        "media checkpoints clear",
        conn.execute(
            "DELETE FROM media_checkpoints WHERE version_id = ?1",
            params![version_id],
        ),
    )?;
    crate::storage::db::map_db(
        "media frames reset",
        conn.execute(
            "UPDATE media_frames
             SET pixel_sha256 = NULL, png_cache_key = NULL, sample_roles_json = '[]'
             WHERE version_id = ?1",
            params![version_id],
        ),
    )?;
    crate::storage::db::map_db(
        "media index derived clear",
        conn.execute(
            "DELETE FROM derived_outputs
             WHERE version_id = ?1 AND processor_id = ?2
               AND output_kind IN ('media_frame', 'waveform')",
            params![version_id, MEDIA_INDEX_PROCESSOR_ID],
        ),
    )?;
    let _ = now_text;
    Ok(())
}

fn set_media_index_pending(
    conn: &Connection,
    asset_id: &str,
    version_id: &str,
    source_digest: &str,
    job_id: &str,
    now_text: &str,
) -> Result<(), ApiError> {
    crate::storage::db::map_db(
        "media index pending state",
        conn.execute(
            "INSERT INTO media_index_state(
                version_id, asset_id, source_digest, status, statistics_json,
                warnings_json, tools_json, job_id, updated_at
             ) VALUES (?1, ?2, ?3, 'pending', '{}', '[]', '[]', ?4, ?5)
             ON CONFLICT(version_id) DO UPDATE SET
                asset_id = excluded.asset_id,
                source_digest = excluded.source_digest,
                status = 'pending',
                job_id = excluded.job_id,
                updated_at = excluded.updated_at",
            params![version_id, asset_id, source_digest, job_id, now_text],
        ),
    )?;
    Ok(())
}

fn enqueue_media_index_tx(
    conn: &Connection,
    asset_id: &str,
    version_id: &str,
    force: bool,
    now_text: &str,
) -> Result<(String, bool), ApiError> {
    let asset = assets::load_asset(conn, asset_id)?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    if asset.asset_class != AssetClass::TimedMedia {
        return Err(invalid(
            "asset is not timed media",
            "asset_id",
            "unsupported_asset_class",
        ));
    }
    let version = assets::load_version(conn, version_id)?
        .filter(|version| version.asset_id == asset_id)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    if let Some((active_job_id, status)) = active_media_index_job(conn, asset_id, version_id)? {
        if !force || status == "running" {
            return Ok((active_job_id, true));
        }
        // Forced rerun while a queued job exists: reuse the single active job
        // and reset its progress atomically instead of creating a second
        // active job that would race on checkpoints.
        clear_media_index_progress_tx(conn, version_id, now_text)?;
        let payload = json!({
            "asset_id": asset_id,
            "version_id": version_id,
            "force": true,
            "allow_stale": asset.current_version_id.as_deref() != Some(version_id),
        });
        crate::storage::db::map_db(
            "media index queued force payload",
            conn.execute(
                "UPDATE jobs SET payload_json = ?1, updated_at = ?2
                 WHERE job_id = ?3 AND status = 'queued'",
                params![
                    crate::storage::store::canonical_json(&payload),
                    now_text,
                    active_job_id
                ],
            ),
        )?;
        set_media_index_pending(
            conn,
            asset_id,
            version_id,
            &primary_sha(&version).unwrap_or_default(),
            &active_job_id,
            now_text,
        )?;
        return Ok((active_job_id, true));
    }
    let source_digest = primary_sha(&version).unwrap_or_default();
    if !force
        && let Some(state) = load_media_index_state(conn, version_id)?
        && state.status == "done"
        && state.source_digest == source_digest
        && let Some(job_id) = state.job_id
    {
        return Ok((job_id, true));
    }
    if force {
        clear_media_index_progress_tx(conn, version_id, now_text)?;
    }
    let job_id = crate::jobs::new_job_id();
    let allow_stale = asset.current_version_id.as_deref() != Some(version_id);
    let payload = json!({
        "asset_id": asset_id,
        "version_id": version_id,
        "force": force,
        "allow_stale": allow_stale,
    });
    crate::jobs::insert_job(
        conn,
        &NewJob {
            job_id: job_id.clone(),
            kind: JobKind::MediaIndex,
            owner_kind: JobOwnerKind::Admin,
            owner_session_id: None,
            library_visible: true,
            total: 0,
            payload,
            created_at: now_text.to_string(),
        },
        &[],
    )?;
    if force {
        set_media_index_pending(
            conn,
            asset_id,
            version_id,
            &source_digest,
            &job_id,
            now_text,
        )?;
    }
    Ok((job_id, false))
}

/// Called inside authoritative import/replace transactions. Schedules a
/// media index job for timed media without blocking queries; repeated calls
/// reuse an active job or completed state for the same immutable source.
pub(crate) fn enqueue_after_version_created_tx(
    conn: &Connection,
    asset_id: &str,
    version_id: &str,
    now_text: &str,
) -> Result<(), ApiError> {
    let Some(asset) = assets::load_asset(conn, asset_id)? else {
        return Ok(());
    };
    if asset.asset_class != AssetClass::TimedMedia {
        return Ok(());
    }
    if asset.lifecycle != shiori_api::LifecycleState::Active {
        return Ok(());
    }
    let _ = enqueue_media_index_tx(conn, asset_id, version_id, false, now_text)?;
    Ok(())
}

/// Enqueues media index work for active timed-media versions whose derived
/// index state is missing (for example after backup restore or manual derived
/// cleanup). Called by the worker loop; active jobs are reused.
pub(crate) fn repair_missing_media_index(state: &CoreState) -> Result<u64, ApiError> {
    let missing: Vec<(String, String)> = {
        let conn = state.db.lock();
        let mut statement = crate::storage::db::map_db(
            "media index repair prepare",
            conn.prepare(
                "SELECT a.asset_id, a.current_version_id
                 FROM assets a
                 WHERE a.lifecycle = 'active'
                   AND a.asset_class = 'timed_media'
                   AND a.current_version_id IS NOT NULL
                   AND NOT EXISTS (
                     SELECT 1 FROM media_index_state s
                     WHERE s.version_id = a.current_version_id
                   )
                   AND NOT EXISTS (
                     SELECT 1 FROM jobs j
                     WHERE j.kind = 'media_index'
                       AND j.status IN ('queued', 'running')
                       AND json_extract(j.payload_json, '$.asset_id') = a.asset_id
                       AND json_extract(j.payload_json, '$.version_id') = a.current_version_id
                   )
                 ORDER BY a.asset_id ASC",
            ),
        )?;
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
        crate::storage::db::map_db("media index repair query", rows)?
    };
    let mut enqueued = 0u64;
    for (asset_id, version_id) in missing {
        let now_text = now_rfc3339();
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        let (_, reused) = enqueue_media_index_tx(&tx, &asset_id, &version_id, false, &now_text)?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
        if !reused {
            enqueued += 1;
        }
    }
    Ok(enqueued)
}

pub(crate) fn submit(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> (Result<Value, ApiError>, bool) {
    match submit_inner(state, auth, values, idempotency_key, request_id) {
        Ok(value) => (Ok(value), true),
        Err(error) => (Err(error), false),
    }
}

fn submit_inner(
    state: &CoreState,
    auth: &AuthContext,
    values: &Value,
    idempotency_key: Option<&str>,
    request_id: &str,
) -> Result<Value, ApiError> {
    const METHOD: &str = "admin.media_index.submit";
    crate::process::params::check_known_keys(
        values,
        &["asset_id", "version_id", "force"],
        "admin.media_index.submit params",
    )?;
    let parsed: MediaIndexSubmitParams = crate::process::params::deserialize(values)?;
    if parsed.asset_id.is_empty() {
        return Err(
            crate::process::params::invalid_params("asset_id must not be empty")
                .with_detail("field", "asset_id")
                .with_detail("reason", "invalid_value"),
        );
    }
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
    let asset = assets::load_asset(&tx, &parsed.asset_id)?
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    if asset.lifecycle == shiori_api::LifecycleState::Purged {
        return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
    }
    if asset.asset_class != AssetClass::TimedMedia {
        return Err(invalid(
            "asset is not timed media",
            "asset_id",
            "unsupported_asset_class",
        ));
    }
    let version_id = match &parsed.version_id {
        Some(id) => id.clone(),
        None => asset
            .current_version_id
            .clone()
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?,
    };
    let version = assets::load_version(&tx, &version_id)?
        .filter(|version| version.asset_id == asset.asset_id)
        .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
    let force = parsed.force.unwrap_or(false);
    let (job_id, reused) =
        enqueue_media_index_tx(&tx, &asset.asset_id, &version.version_id, force, &now_text)?;
    let value = serde_json::to_value(MediaIndexSubmitResult {
        job_id,
        asset_id: asset.asset_id.clone(),
        version_id: version.version_id.clone(),
        reused,
    })
    .map_err(|error| crate::storage::db::internal_error("result encode", error))?;
    crate::storage::store::insert_audit(
        &tx,
        &auth.audit_record(
            &now_text,
            request_id,
            METHOD,
            Some(&format!("asset:{}", asset.asset_id)),
            "ok",
            None,
            json!({
                "asset_id": asset.asset_id,
                "version_id": version.version_id,
                "force": force,
                "reused": reused,
                "job_id": value.get("job_id"),
            }),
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
    crate::storage::db::map_db("transaction commit", tx.commit())?;
    Ok(value)
}

// ---------------------------------------------------------------------------
// Runner implementation
// ---------------------------------------------------------------------------

fn check_cancel(state: &CoreState, job_id: &str) -> Result<(), ApiError> {
    crate::jobs::check_cancelled(state, job_id)
}

fn tool_refs(tools: &MediaTools) -> Vec<Value> {
    tools
        .tool_refs()
        .into_iter()
        .map(|tool| json!({"id": tool.id, "version": tool.version}))
        .collect()
}

fn resume_digest(
    version_id: &str,
    blob_sha: &str,
    tracks: &[TimedTrackView],
    tools: &MediaTools,
) -> String {
    let tracks_json: Vec<Value> = tracks
        .iter()
        .map(|track| {
            json!({
                "track_id": track.track_id,
                "stream_index": track.stream_index,
                "kind": track.kind,
                "codec": track.codec,
                "time_base": {"num": track.time_base.num, "den": track.time_base.den},
                "start_pts": track.start_pts,
                "duration_ms": track.duration_ms,
            })
        })
        .collect();
    sha256_hex(
        crate::storage::store::canonical_json(&json!({
            "processor": {"id": MEDIA_INDEX_PROCESSOR_ID, "version": MEDIA_INDEX_PROCESSOR_VERSION},
            "version_id": version_id,
            "blob_sha256": blob_sha,
            "tracks": tracks_json,
            "tools": tool_refs(tools),
        }))
        .as_bytes(),
    )
}

fn checkpoint_matches(checkpoint: &CheckpointState, digest: &str) -> bool {
    checkpoint
        .view
        .cursor
        .get("resume_digest")
        .and_then(Value::as_str)
        == Some(digest)
}

fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, ApiError> {
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|error| crate::storage::db::internal_error("media index png header", error))?;
        writer
            .write_image_data(rgba)
            .map_err(|error| crate::storage::db::internal_error("media index png write", error))?;
    }
    Ok(output)
}

fn descriptor_for_subtitle(relative_path: &str) -> Option<&'static content::FormatDescriptor> {
    let extension = relative_path
        .to_ascii_lowercase()
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_string();
    match extension.as_str() {
        "srt" => content::format_descriptor("srt"),
        "vtt" | "webvtt" => content::format_descriptor("webvtt"),
        "ass" | "ssa" => content::format_descriptor("ass"),
        _ => None,
    }
}

fn synthetic_subtitle_file(
    role: FileRole,
    ordinal: u32,
    relative_path: String,
    bytes: Vec<u8>,
    mime: &str,
) -> PackageFile {
    let sha256 = sha256_hex(&bytes);
    let size_bytes = bytes.len() as u64;
    PackageFile {
        role,
        ordinal,
        relative_path: relative_path.clone(),
        name: relative_path
            .rsplit('/')
            .next()
            .unwrap_or("subtitle.srt")
            .to_string(),
        mime: mime.to_string(),
        bytes,
        sha256: sha256.clone(),
        size_bytes,
        technical_facts: content::neutral_facts(mime.to_string(), size_bytes, sha256),
        pixels: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn subtitle_units_from_parsed(
    parsed_units: &[ParsedUnit],
    format_id: &str,
    track_id: &str,
    source: &str,
    file_role: FileRole,
    ordinal: u32,
    relative_path: Option<String>,
    language: Option<String>,
    extra_metadata: Value,
) -> Vec<TimedUnitInput> {
    let mut units = Vec::with_capacity(parsed_units.len());
    for parsed in parsed_units {
        if parsed.kind != "subtitle_cue" {
            continue;
        }
        let start_ms = parsed
            .start_ms
            .or_else(|| parsed.locator.get("start_ms").and_then(Value::as_u64));
        let end_ms = parsed
            .end_ms
            .or_else(|| parsed.locator.get("end_ms").and_then(Value::as_u64));
        let mut locator = parsed.locator.clone();
        if let Some(object) = locator.as_object_mut() {
            object.insert("source".to_string(), json!(source));
            object.insert("format".to_string(), json!(format_id));
            object.insert("track_id".to_string(), json!(track_id));
            if let Some(relative) = &relative_path {
                object.insert("relative_path".to_string(), json!(relative));
            }
            if let Some(start) = start_ms {
                object.insert("start_ms".to_string(), json!(start));
            }
            if let Some(end) = end_ms {
                object.insert("end_ms".to_string(), json!(end));
            }
        }
        let mut metadata = json!({
            "source": source,
            "format": format_id,
            "track_id": track_id,
            "file_role": assets::role_as_str(file_role),
            "ordinal": ordinal,
        });
        if let Some(relative) = &relative_path {
            metadata["relative_path"] = json!(relative);
        }
        if let Some(language) = &language {
            metadata["language"] = json!(language);
        }
        if let Some(extra) = extra_metadata.as_object() {
            for (key, value) in extra {
                metadata[key] = value.clone();
            }
        }
        units.push(TimedUnitInput {
            kind: "subtitle_cue".to_string(),
            file_role,
            ordinal,
            relative_path: relative_path.clone(),
            locator,
            text: parsed.text.clone(),
            metadata,
            track_id: Some(track_id.to_string()),
            start_ms,
            end_ms,
        });
    }
    units
}

fn stage_result(
    stage: &str,
    status: &str,
    units: u32,
    frames: u32,
    warnings: &[ContentWarning],
) -> MediaIndexStageResult {
    MediaIndexStageResult {
        stage: stage.to_string(),
        status: status.to_string(),
        units,
        frames,
        warnings: warnings.to_vec(),
    }
}

struct IndexContext<'a> {
    state: &'a CoreState,
    job_id: &'a str,
    asset: &'a AssetRow,
    version: &'a VersionRow,
    blob_path: PathBuf,
    tracks: Vec<TimedTrackView>,
    tools: MediaTools,
    digest: String,
    temp_dir: PathBuf,
    warnings: Vec<ContentWarning>,
    stages: Vec<MediaIndexStageResult>,
    tool_missing: bool,
}

fn run_media_index(state: &CoreState, job: &ClaimedJob) -> Result<MediaIndexJobResult, ApiError> {
    let asset_id = job
        .payload
        .get("asset_id")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            invalid(
                "job payload is missing asset_id",
                "asset_id",
                "invalid_value",
            )
        })?
        .to_string();
    let version_id = job
        .payload
        .get("version_id")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            invalid(
                "job payload is missing version_id",
                "version_id",
                "invalid_value",
            )
        })?
        .to_string();
    let force = job
        .payload
        .get("force")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let allow_stale = job
        .payload
        .get("allow_stale")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (asset, version) = {
        let conn = state.db.lock();
        let asset = assets::load_asset(&conn, &asset_id)?
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
        let version = assets::load_version(&conn, &version_id)?
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "resource not found"))?;
        if version.asset_id != asset.asset_id {
            return Err(ApiError::new(ErrorCode::NotFound, "resource not found"));
        }
        (asset, version)
    };
    if asset.asset_class != AssetClass::TimedMedia {
        return Err(invalid(
            "asset is not timed media",
            "asset_id",
            "unsupported_asset_class",
        ));
    }
    let blob_sha = primary_sha(&version).unwrap_or_default();
    if asset.lifecycle != shiori_api::LifecycleState::Active
        || (!allow_stale
            && asset.current_version_id.as_deref() != Some(version.version_id.as_str()))
    {
        let result = MediaIndexJobResult {
            asset_id: asset.asset_id,
            version_id: version.version_id,
            status: "skipped".to_string(),
            source_digest: blob_sha,
            tool_missing: false,
            stages: Vec::new(),
            statistics: json!({"stale_version": true}),
            warnings: vec![warning_with(
                "version_changed",
                "trimed media version is no longer current; media index skipped",
                json!({}),
            )],
            checkpoints: Vec::new(),
        };
        return Ok(result);
    }
    let (blob_path, actual_blob_sha) = crate::timed::primary_blob_path(state, &version)?;
    if fs::symlink_metadata(&blob_path).is_err() {
        return Err(ApiError::new(ErrorCode::Internal, "source blob is missing"));
    }
    let library_root = state.library.root().to_path_buf();
    let tools = tools::probe_media_tools(Some(&library_root));
    // Ensure the content profile exists (lazy rebuild after restore) without
    // holding a database lock while external tools run.
    let (stored_profile, _) = content::ensure_profile(state, &asset, &version)?;
    let tracks = {
        let conn = state.db.lock();
        crate::timed::load_timed_tracks(&conn, &version.version_id)?
    };
    let digest = resume_digest(&version.version_id, &actual_blob_sha, &tracks, &tools);
    let temp_dir = crate::timed::timed_temp_dir(state);
    let mut initial_warnings = Vec::new();
    if stored_profile.profile.parse_state == ContentParseState::Failed {
        initial_warnings.push(warning_with(
            "media_profile_failed",
            "media container could not be probed; derived media indexing was skipped",
            json!({}),
        ));
    }
    let mut ctx = IndexContext {
        state,
        job_id: &job.job_id,
        asset: &asset,
        version: &version,
        blob_path,
        tracks: tracks.clone(),
        tools,
        digest,
        temp_dir,
        warnings: initial_warnings,
        stages: Vec::new(),
        tool_missing: matches!(
            stored_profile.profile.parse_state,
            ContentParseState::ToolMissing
        ),
    };
    if force {
        let now_text = now_rfc3339();
        let mut conn = state.db.lock();
        let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
        clear_media_index_progress_tx(&tx, &version.version_id, &now_text)?;
        crate::storage::db::map_db("transaction commit", tx.commit())?;
    }
    {
        let now_text = now_rfc3339();
        let conn = state.db.lock();
        crate::storage::db::map_db(
            "media index pending state",
            conn.execute(
                "INSERT INTO media_index_state(
                    version_id, asset_id, source_digest, status, statistics_json,
                    warnings_json, tools_json, job_id, updated_at
                 ) VALUES (?1, ?2, ?3, 'pending', '{}', '[]', ?4, ?5, ?6)
                 ON CONFLICT(version_id) DO UPDATE SET
                    source_digest = excluded.source_digest,
                    status = 'pending',
                    job_id = excluded.job_id,
                    updated_at = excluded.updated_at",
                params![
                    version.version_id,
                    asset.asset_id,
                    actual_blob_sha,
                    serde_json::to_string(&ctx.tools.tool_refs())
                        .unwrap_or_else(|_| "[]".to_string()),
                    job.job_id,
                    now_text,
                ],
            ),
        )?;
    }

    check_cancel(state, &job.job_id)?;
    index_sidecar_subtitles(&mut ctx)?;
    check_cancel(state, &job.job_id)?;
    index_embedded_subtitles(&mut ctx)?;
    check_cancel(state, &job.job_id)?;
    index_storyboard_frames(&mut ctx)?;
    check_cancel(state, &job.job_id)?;
    index_audio_waveforms(&mut ctx)?;
    check_cancel(state, &job.job_id)?;

    let checkpoints = {
        let conn = state.db.lock();
        load_checkpoints(&conn, &version.version_id)?
    };
    let partial = ctx.stages.iter().any(|stage| stage.status != "done")
        || !ctx.warnings.is_empty()
        || ctx.tool_missing;
    let status = if partial { "partial" } else { "done" };
    let statistics = json!({
        "stage_count": ctx.stages.len(),
        "unit_stages": ctx.stages.iter().filter(|stage| stage.units > 0).count(),
        "sampled_frames": ctx.stages.iter().map(|stage| stage.frames).sum::<u32>(),
        "track_count": ctx.tracks.len(),
        "video_track_count": ctx.tracks.iter().filter(|track| track.kind == TimedTrackKind::Video).count(),
        "audio_track_count": ctx.tracks.iter().filter(|track| track.kind == TimedTrackKind::Audio).count(),
        "subtitle_track_count": ctx.tracks.iter().filter(|track| track.kind == TimedTrackKind::Subtitle).count(),
        "tool_missing": ctx.tool_missing,
        "audition_via": "content.audition",
        "stages": ctx.stages,
    });
    let now_text = now_rfc3339();
    {
        let conn = state.db.lock();
        if crate::jobs::is_cancel_requested_in_tx(&conn, &job.job_id)? {
            return Err(crate::jobs::job_cancelled_error(&job.job_id));
        }
        crate::storage::db::map_db(
            "media index state upsert",
            conn.execute(
                "INSERT INTO media_index_state(
                    version_id, asset_id, source_digest, status, statistics_json,
                    warnings_json, tools_json, job_id, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(version_id) DO UPDATE SET
                    asset_id = excluded.asset_id,
                    source_digest = excluded.source_digest,
                    status = excluded.status,
                    statistics_json = excluded.statistics_json,
                    warnings_json = excluded.warnings_json,
                    tools_json = excluded.tools_json,
                    job_id = excluded.job_id,
                    updated_at = excluded.updated_at",
                params![
                    version.version_id,
                    asset.asset_id,
                    actual_blob_sha,
                    status,
                    crate::storage::store::canonical_json(&statistics),
                    serde_json::to_string(&ctx.warnings).unwrap_or_else(|_| "[]".to_string()),
                    serde_json::to_string(&ctx.tools.tool_refs())
                        .unwrap_or_else(|_| "[]".to_string()),
                    job.job_id,
                    now_text,
                ],
            ),
        )?;
        crate::storage::store::set_setting(&conn, "search_documents_reconcile", "true")?;
        crate::analysis::on_media_index_ready_tx(
            &conn,
            &ctx.asset.asset_id,
            &ctx.version.version_id,
            &now_text,
        )?;
    }
    let result_asset_id = asset.asset_id.clone();
    let result_version_id = version.version_id.clone();
    let result_tool_missing = ctx.tool_missing;
    let result_stages = std::mem::take(&mut ctx.stages);
    let result_warnings = std::mem::take(&mut ctx.warnings);
    Ok(MediaIndexJobResult {
        asset_id: result_asset_id,
        version_id: result_version_id,
        status: status.to_string(),
        source_digest: actual_blob_sha,
        tool_missing: result_tool_missing,
        stages: result_stages,
        statistics,
        warnings: result_warnings,
        checkpoints,
    })
}

fn index_sidecar_subtitles(ctx: &mut IndexContext<'_>) -> Result<(), ApiError> {
    let sidecars: Vec<_> = ctx
        .version
        .file_refs
        .iter()
        .filter(|file_ref| file_ref.role == FileRole::Subtitle)
        .cloned()
        .collect();
    if sidecars.is_empty() {
        return Ok(());
    }
    let mut stage_units = 0u32;
    let mut stage_warnings = Vec::new();
    let mut stage_failed = false;
    let mut used_tracks = BTreeSet::new();
    for (index, file_ref) in sidecars.iter().enumerate() {
        check_cancel(ctx.state, ctx.job_id)?;
        let mut track_id = format!("sub{}", file_ref.ordinal);
        if !used_tracks.insert(track_id.clone()) {
            track_id = format!("sub{}_{}", file_ref.ordinal, index);
            used_tracks.insert(track_id.clone());
        }
        let relative_path = file_ref
            .relative_path
            .clone()
            .unwrap_or_else(|| file_ref.name.clone());
        let Some(descriptor) = descriptor_for_subtitle(&relative_path) else {
            let warning = warning_with(
                "subtitle_format_unsupported",
                "sidecar subtitle format is not supported; file remains in the version package",
                json!({"relative_path": relative_path, "ordinal": file_ref.ordinal}),
            );
            ctx.warnings.push(warning.clone());
            stage_warnings.push(warning);
            stage_failed = true;
            continue;
        };
        let resumed = {
            let conn = ctx.state.db.lock();
            load_checkpoint(
                &conn,
                &ctx.version.version_id,
                "subtitles_sidecar",
                Some(&track_id),
            )?
        };
        if let Some(checkpoint) = &resumed
            && checkpoint.view.status == "done"
            && checkpoint_matches(checkpoint, &ctx.digest)
            && checkpoint
                .view
                .cursor
                .get("file_sha256")
                .and_then(Value::as_str)
                == Some(file_ref.blob_sha256.as_str())
        {
            let resumed_units = checkpoint
                .view
                .cursor
                .get("units")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            // Re-inserting is unnecessary: units survive restarts. Count them.
            stage_units = stage_units.saturating_add(resumed_units);
            continue;
        }
        let blob_path =
            crate::storage::blob::blob_path(ctx.state.library.root(), &file_ref.blob_sha256);
        let metadata = match fs::metadata(&blob_path) {
            Ok(meta) => meta,
            Err(_) => {
                let warning = warning_with(
                    "subtitle_blob_missing",
                    "sidecar subtitle blob is missing; skipped",
                    json!({"relative_path": relative_path, "ordinal": file_ref.ordinal}),
                );
                ctx.warnings.push(warning.clone());
                stage_warnings.push(warning);
                stage_failed = true;
                continue;
            }
        };
        if metadata.len() > MAX_SIDECAR_BYTES {
            let warning = warning_with(
                "subtitle_too_large",
                "sidecar subtitle exceeds the size limit; skipped",
                json!({"relative_path": relative_path, "file_role": "subtitle"}),
            );
            ctx.warnings.push(warning.clone());
            stage_warnings.push(warning);
            stage_failed = true;
            continue;
        }
        let bytes = match fs::read(&blob_path) {
            Ok(bytes) => bytes,
            Err(_) => {
                let warning = warning_with(
                    "subtitle_read_failed",
                    "sidecar subtitle could not be read; skipped",
                    json!({"relative_path": relative_path, "ordinal": file_ref.ordinal}),
                );
                ctx.warnings.push(warning.clone());
                stage_warnings.push(warning);
                stage_failed = true;
                continue;
            }
        };
        let mime = if file_ref.mime.is_empty() {
            "text/plain".to_string()
        } else {
            file_ref.mime.clone()
        };
        let file = synthetic_subtitle_file(
            FileRole::Subtitle,
            file_ref.ordinal,
            relative_path.clone(),
            bytes,
            &mime,
        );
        let parsed = match content::text::parse_subtitles(descriptor, &file) {
            Ok(parsed) => parsed,
            Err(error) => {
                let warning = warning_with(
                    "subtitle_parse_failed",
                    "sidecar subtitle could not be parsed; skipped",
                    json!({
                        "relative_path": relative_path,
                        "ordinal": file_ref.ordinal,
                        "reason": error.details.get("reason"),
                    }),
                );
                ctx.warnings.push(warning.clone());
                stage_warnings.push(warning);
                stage_failed = true;
                continue;
            }
        };
        let units = subtitle_units_from_parsed(
            &parsed.units,
            descriptor.format_id,
            &track_id,
            "sidecar",
            FileRole::Subtitle,
            file_ref.ordinal,
            Some(relative_path.clone()),
            None,
            json!({}),
        );
        let unit_count = units.len() as u32;
        let output_digest = sha256_hex(
            crate::storage::store::canonical_json(&json!({
                "track_id": track_id,
                "units": units.iter().map(|unit| json!({"locator": unit.locator, "text": unit.text})).collect::<Vec<_>>(),
            }))
            .as_bytes(),
        );
        let now_text = now_rfc3339();
        {
            let mut conn = ctx.state.db.lock();
            let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
            if crate::jobs::is_cancel_requested_in_tx(&tx, ctx.job_id)? {
                return Err(crate::jobs::job_cancelled_error(ctx.job_id));
            }
            content::replace_timed_units_tx(
                &tx,
                &ctx.version.version_id,
                &ctx.asset.asset_id,
                "subtitle_cue",
                Some(&track_id),
                None,
                &units,
                &now_text,
            )?;
            save_checkpoint(
                &tx,
                &ctx.version.version_id,
                "subtitles_sidecar",
                Some(&track_id),
                None,
                None,
                "done",
                &json!({
                    "resume_digest": ctx.digest,
                    "file_sha256": file.sha256,
                    "relative_path": relative_path,
                    "units": unit_count,
                    "format": descriptor.format_id,
                }),
                Some(&output_digest),
                &now_text,
            )?;
            crate::storage::db::map_db("transaction commit", tx.commit())?;
        }
        stage_units = stage_units.saturating_add(unit_count);
    }
    ctx.stages.push(stage_result(
        "subtitles_sidecar",
        if stage_failed { "partial" } else { "done" },
        stage_units,
        0,
        &stage_warnings,
    ));
    Ok(())
}

fn index_embedded_subtitles(ctx: &mut IndexContext<'_>) -> Result<(), ApiError> {
    let subtitle_tracks: Vec<TimedTrackView> = ctx
        .tracks
        .iter()
        .filter(|track| track.kind == TimedTrackKind::Subtitle)
        .cloned()
        .collect();
    if subtitle_tracks.is_empty() {
        return Ok(());
    }
    let mut stage_units = 0u32;
    let mut stage_warnings = Vec::new();
    let mut stage_failed = false;
    for track in subtitle_tracks {
        check_cancel(ctx.state, ctx.job_id)?;
        let resumed = {
            let conn = ctx.state.db.lock();
            load_checkpoint(
                &conn,
                &ctx.version.version_id,
                "subtitles_embedded",
                Some(&track.track_id),
            )?
        };
        if let Some(checkpoint) = &resumed {
            if checkpoint.view.status == "done" && checkpoint_matches(checkpoint, &ctx.digest) {
                let units = checkpoint
                    .view
                    .cursor
                    .get("units")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32;
                stage_units = stage_units.saturating_add(units);
                continue;
            }
            if checkpoint.view.status == "failed"
                && checkpoint_matches(checkpoint, &ctx.digest)
                && checkpoint.view.cursor.get("reason").and_then(Value::as_str)
                    == Some("tool_missing")
                && !ctx.tools.ffmpeg_available()
            {
                ctx.tool_missing = true;
                let warning = warning_with(
                    "tool_missing",
                    "ffmpeg is not available; embedded subtitles were skipped",
                    json!({"tool": "ffmpeg", "track_id": track.track_id}),
                );
                ctx.warnings.push(warning.clone());
                stage_warnings.push(warning);
                stage_failed = true;
                continue;
            }
        }
        if !ctx.tools.ffmpeg_available() {
            ctx.tool_missing = true;
            let warning = warning_with(
                "tool_missing",
                "ffmpeg is not available; embedded subtitles were skipped",
                json!({"tool": "ffmpeg", "track_id": track.track_id}),
            );
            ctx.warnings.push(warning.clone());
            stage_warnings.push(warning);
            stage_failed = true;
            let now_text = now_rfc3339();
            let conn = ctx.state.db.lock();
            save_checkpoint(
                &conn,
                &ctx.version.version_id,
                "subtitles_embedded",
                Some(&track.track_id),
                None,
                None,
                "failed",
                &json!({"resume_digest": ctx.digest, "reason": "tool_missing"}),
                None,
                &now_text,
            )?;
            continue;
        }
        let extracted = match crate::timed::extract_embedded_subtitle(
            &ctx.blob_path,
            &track,
            &ctx.tools,
            &ctx.temp_dir,
        ) {
            Ok(bytes) => bytes,
            Err(error) => {
                let warning = warning_with(
                    "subtitle_extraction_failed",
                    "embedded subtitle stream could not be extracted; skipped",
                    json!({
                        "track_id": track.track_id,
                        "stream_index": track.stream_index,
                        "reason": error.details.get("reason"),
                    }),
                );
                ctx.warnings.push(warning.clone());
                stage_warnings.push(warning);
                stage_failed = true;
                let now_text = now_rfc3339();
                let conn = ctx.state.db.lock();
                save_checkpoint(
                    &conn,
                    &ctx.version.version_id,
                    "subtitles_embedded",
                    Some(&track.track_id),
                    None,
                    None,
                    "failed",
                    &json!({"resume_digest": ctx.digest, "reason": "extract_failed"}),
                    None,
                    &now_text,
                )?;
                continue;
            }
        };
        let Some(srt_descriptor) = content::format_descriptor("srt") else {
            continue;
        };
        let file = synthetic_subtitle_file(
            FileRole::Subtitle,
            track.stream_index,
            format!("embedded-{}.srt", track.track_id),
            extracted,
            "text/plain",
        );
        let parsed = match content::text::parse_subtitles(srt_descriptor, &file) {
            Ok(parsed) => parsed,
            Err(error) => {
                let warning = warning_with(
                    "embedded_subtitle_parse_failed",
                    "embedded subtitle stream contains no parsable cues; skipped",
                    json!({
                        "track_id": track.track_id,
                        "reason": error.details.get("reason"),
                    }),
                );
                ctx.warnings.push(warning.clone());
                stage_warnings.push(warning);
                stage_failed = true;
                let now_text = now_rfc3339();
                let conn = ctx.state.db.lock();
                save_checkpoint(
                    &conn,
                    &ctx.version.version_id,
                    "subtitles_embedded",
                    Some(&track.track_id),
                    None,
                    None,
                    "failed",
                    &json!({"resume_digest": ctx.digest, "reason": "parse_failed"}),
                    None,
                    &now_text,
                )?;
                continue;
            }
        };
        let units = subtitle_units_from_parsed(
            &parsed.units,
            "srt",
            &track.track_id,
            "embedded",
            FileRole::Primary,
            0,
            None,
            track.language.clone(),
            json!({"codec": track.codec, "stream_index": track.stream_index}),
        );
        let unit_count = units.len() as u32;
        let output_digest = sha256_hex(
            crate::storage::store::canonical_json(&json!({
                "track_id": track.track_id,
                "units": units.iter().map(|unit| json!({"locator": unit.locator, "text": unit.text})).collect::<Vec<_>>(),
            }))
            .as_bytes(),
        );
        let now_text = now_rfc3339();
        {
            let mut conn = ctx.state.db.lock();
            let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
            if crate::jobs::is_cancel_requested_in_tx(&tx, ctx.job_id)? {
                return Err(crate::jobs::job_cancelled_error(ctx.job_id));
            }
            content::replace_timed_units_tx(
                &tx,
                &ctx.version.version_id,
                &ctx.asset.asset_id,
                "subtitle_cue",
                Some(&track.track_id),
                None,
                &units,
                &now_text,
            )?;
            save_checkpoint(
                &tx,
                &ctx.version.version_id,
                "subtitles_embedded",
                Some(&track.track_id),
                None,
                None,
                "done",
                &json!({
                    "resume_digest": ctx.digest,
                    "units": unit_count,
                    "language": track.language,
                }),
                Some(&output_digest),
                &now_text,
            )?;
            crate::storage::db::map_db("transaction commit", tx.commit())?;
        }
        stage_units = stage_units.saturating_add(unit_count);
    }
    ctx.stages.push(stage_result(
        "subtitles_embedded",
        if stage_failed { "partial" } else { "done" },
        stage_units,
        0,
        &stage_warnings,
    ));
    Ok(())
}

fn uniform_positions(count: usize, target: usize) -> Vec<usize> {
    if count == 0 || target == 0 {
        return Vec::new();
    }
    let mut positions = BTreeSet::new();
    if target == 1 || count == 1 {
        positions.insert(0);
    } else {
        for index in 0..target {
            positions.insert(index * (count - 1) / (target - 1));
        }
    }
    positions.into_iter().collect()
}

fn uniform_subset(items: &[usize], target: usize) -> Vec<usize> {
    if items.is_empty() || target == 0 {
        return Vec::new();
    }
    if target == 1 || items.len() == 1 {
        return vec![items[0]];
    }
    let mut selected = BTreeSet::new();
    for index in 0..target {
        selected.insert(items[index * (items.len() - 1) / (target - 1)]);
    }
    selected.into_iter().collect()
}

/// Deterministic storyboard sample positions: keyframes are preferred inside
/// the frame budget and remaining slots are filled with evenly spaced frames;
/// tracks without keyframe metadata fall back to uniform sampling.
pub(crate) fn select_sample_positions(frames: &[crate::timed::StoredMediaFrame]) -> Vec<usize> {
    let count = frames.len();
    let target = count.min(MAX_SAMPLE_FRAMES);
    if target == 0 || count <= target {
        return (0..count).collect();
    }
    let keyframes: Vec<usize> = frames
        .iter()
        .enumerate()
        .filter(|(_, frame)| frame.keyframe)
        .map(|(index, _)| index)
        .collect();
    if keyframes.is_empty() {
        return uniform_positions(count, target);
    }
    let mut positions = BTreeSet::new();
    if keyframes.len() >= target {
        positions.extend(uniform_subset(&keyframes, target));
    } else {
        positions.extend(keyframes.iter().copied());
        for position in uniform_positions(count, target) {
            if positions.len() >= target {
                break;
            }
            positions.insert(position);
        }
    }
    positions.into_iter().collect()
}

fn frames_checkpoint(
    ctx: &IndexContext<'_>,
    track_id: &str,
) -> Result<Option<CheckpointState>, ApiError> {
    let conn = ctx.state.db.lock();
    load_checkpoint(&conn, &ctx.version.version_id, "frames", Some(track_id))
}

fn index_storyboard_frames(ctx: &mut IndexContext<'_>) -> Result<(), ApiError> {
    let video_tracks: Vec<TimedTrackView> = ctx
        .tracks
        .iter()
        .filter(|track| track.kind == TimedTrackKind::Video)
        .cloned()
        .collect();
    if video_tracks.is_empty() {
        return Ok(());
    }
    if !ctx.tools.ffmpeg_available() {
        ctx.tool_missing = true;
        let warning = warning_with(
            "tool_missing",
            "ffmpeg is not available; storyboard frames and frame OCR inputs were skipped",
            json!({"tool": "ffmpeg"}),
        );
        ctx.warnings.push(warning.clone());
        ctx.stages
            .push(stage_result("frames", "skipped", 0, 0, &[warning]));
        return Ok(());
    }
    let mut stage_frames = 0u32;
    let mut stage_warnings = Vec::new();
    let mut stage_failed = false;
    for track in video_tracks {
        check_cancel(ctx.state, ctx.job_id)?;
        let mut frames = {
            let conn = ctx.state.db.lock();
            crate::timed::load_media_frames(&conn, &ctx.version.version_id, &track.track_id)?
        };
        if frames.is_empty() {
            // Media frames are derived data cleared by index rebuilds; probe
            // them again from the immutable source before sampling.
            match crate::timed::resolve_timed_track(
                ctx.state,
                &ctx.asset.asset_id,
                ctx.version,
                Some(&track.track_id),
            ) {
                Ok(resolved) => frames = resolved.frames,
                Err(error) => {
                    let warning = warning_with(
                        "frame_probe_failed",
                        "video track frames could not be re-probed; storyboard sampling skipped",
                        json!({
                            "track_id": track.track_id,
                            "reason": error.details.get("reason"),
                        }),
                    );
                    ctx.warnings.push(warning.clone());
                    stage_warnings.push(warning);
                    stage_failed = true;
                    continue;
                }
            }
        }
        if frames.is_empty() {
            let warning = warning_with(
                "no_video_frames",
                "video track has no probed frames; storyboard sampling skipped",
                json!({"track_id": track.track_id}),
            );
            ctx.warnings.push(warning.clone());
            stage_warnings.push(warning);
            stage_failed = true;
            continue;
        }
        let positions = select_sample_positions(&frames);
        let frame_index = crate::timed::TimedFrameIndex::new(&track, &frames);
        let mut next_position = 0usize;
        if let Some(checkpoint) = frames_checkpoint(ctx, &track.track_id)? {
            if checkpoint.view.status == "done" && checkpoint_matches(&checkpoint, &ctx.digest) {
                let count = checkpoint
                    .view
                    .cursor
                    .get("frames")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32;
                stage_frames = stage_frames.saturating_add(count);
                continue;
            }
            if checkpoint.view.status == "partial" && checkpoint_matches(&checkpoint, &ctx.digest) {
                next_position = checkpoint
                    .view
                    .cursor
                    .get("next_position")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize;
            }
        }
        next_position = next_position.min(positions.len());
        let started_position = next_position;
        {
            let now_text = now_rfc3339();
            let conn = ctx.state.db.lock();
            save_checkpoint(
                &conn,
                &ctx.version.version_id,
                "frames",
                Some(&track.track_id),
                Some(0),
                track.duration_ms,
                "partial",
                &json!({
                    "resume_digest": ctx.digest,
                    "next_position": next_position,
                    "total_positions": positions.len(),
                    "frames": started_position,
                }),
                None,
                &now_text,
            )?;
        }
        let mut chunk_updates: Vec<(u32, String, String, String, Value)> = Vec::new();
        let mut completed_frames = started_position as u32;
        while next_position < positions.len() {
            check_cancel(ctx.state, ctx.job_id)?;
            let delay = crate::process::fault::media_index_delay();
            if !delay.is_zero() {
                std::thread::sleep(delay);
            }
            let position = positions[next_position];
            let frame = &frames[position];
            match crate::timed::extract_source_frame(
                &ctx.blob_path,
                &track,
                frame,
                &ctx.tools,
                &ctx.temp_dir,
            ) {
                Ok(pixels) => {
                    let png = encode_png_rgba(pixels.width, pixels.height, &pixels.rgba)?;
                    let pixel_sha256 = sha256_hex(&pixels.rgba);
                    let png_cache_key = sha256_hex(&png);
                    let relative_path = format!(
                        "media_frames/{}/{}/{}.png",
                        ctx.version.version_id, track.track_id, frame.frame_key
                    );
                    let cache_path = ctx
                        .state
                        .library
                        .root()
                        .join("derived")
                        .join(&relative_path);
                    if let Some(parent) = cache_path.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    crate::storage::fsutil::write_atomic_private(&cache_path, &png).map_err(
                        |error| crate::storage::db::internal_error("media frame cache", error),
                    )?;
                    let (start_ms, end_ms) = frame_index.range_for(frame).ok_or_else(|| {
                        crate::storage::db::internal_error(
                            "media index frame range",
                            "sampled frame missing from timeline index",
                        )
                    })?;
                    let manifest = json!({
                        "asset_id": ctx.asset.asset_id,
                        "version_id": ctx.version.version_id,
                        "track_id": track.track_id,
                        "frame_key": frame.frame_key,
                        "decode_index": frame.decode_index,
                        "source_pts_ticks": frame.source_pts_ticks,
                        "start_ms": start_ms,
                        "end_ms": end_ms,
                        "width": pixels.width,
                        "height": pixels.height,
                        "pixel_sha256": pixel_sha256,
                        "png_cache_key": png_cache_key,
                        "relative_path": relative_path,
                    });
                    chunk_updates.push((
                        frame.decode_index,
                        pixel_sha256,
                        png_cache_key.clone(),
                        relative_path,
                        manifest,
                    ));
                }
                Err(error) => {
                    let warning = warning_with(
                        "frame_extract_failed",
                        "storyboard frame extraction failed; frame skipped",
                        json!({
                            "track_id": track.track_id,
                            "frame_key": frame.frame_key,
                            "reason": error.details.get("reason"),
                        }),
                    );
                    ctx.warnings.push(warning.clone());
                    stage_warnings.push(warning);
                    stage_failed = true;
                }
            }
            next_position += 1;
            completed_frames = next_position as u32;
            if chunk_updates.len() >= FRAME_CHUNK || next_position == positions.len() {
                check_cancel(ctx.state, ctx.job_id)?;
                let now_text = now_rfc3339();
                {
                    let mut conn = ctx.state.db.lock();
                    let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
                    if crate::jobs::is_cancel_requested_in_tx(&tx, ctx.job_id)? {
                        return Err(crate::jobs::job_cancelled_error(ctx.job_id));
                    }
                    for (decode_index, pixel_sha256, png_cache_key, relative_path, manifest) in
                        chunk_updates.drain(..)
                    {
                        crate::storage::db::map_db(
                            "media frame digest update",
                            tx.execute(
                                "UPDATE media_frames
                                 SET pixel_sha256 = ?1, png_cache_key = ?2,
                                     sample_roles_json = ?3
                                 WHERE version_id = ?4 AND track_id = ?5 AND decode_index = ?6",
                                params![
                                    pixel_sha256,
                                    png_cache_key,
                                    json!(["storyboard", "ocr", "visual"]).to_string(),
                                    ctx.version.version_id,
                                    track.track_id,
                                    i64::from(decode_index),
                                ],
                            ),
                        )?;
                        let frame_key = manifest
                            .get("frame_key")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let cache_key = format!(
                            "mf_{}",
                            sha256_hex(
                                format!(
                                    "{}|{}|{}|{}",
                                    ctx.version.version_id,
                                    track.track_id,
                                    frame_key,
                                    png_cache_key
                                )
                                .as_bytes()
                            )
                        );
                        crate::storage::db::map_db(
                            "media frame derived output upsert",
                            tx.execute(
                                "INSERT INTO derived_outputs(
                                    cache_key, output_kind, asset_id, version_id, processor_id,
                                    processor_version, relative_path, content_sha256,
                                    generated_at, manifest_json
                                 ) VALUES (?1, 'media_frame', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                                 ON CONFLICT(cache_key) DO UPDATE SET
                                    relative_path = excluded.relative_path,
                                    content_sha256 = excluded.content_sha256,
                                    generated_at = excluded.generated_at,
                                    manifest_json = excluded.manifest_json",
                                params![
                                    cache_key,
                                    ctx.asset.asset_id,
                                    ctx.version.version_id,
                                    MEDIA_INDEX_PROCESSOR_ID,
                                    MEDIA_INDEX_PROCESSOR_VERSION,
                                    relative_path,
                                    pixel_sha256,
                                    now_text,
                                    crate::storage::store::canonical_json(&manifest),
                                ],
                            ),
                        )?;
                    }
                    let status = if next_position >= positions.len() {
                        "done"
                    } else {
                        "partial"
                    };
                    save_checkpoint(
                        &tx,
                        &ctx.version.version_id,
                        "frames",
                        Some(&track.track_id),
                        Some(0),
                        track.duration_ms,
                        status,
                        &json!({
                            "resume_digest": ctx.digest,
                            "next_position": next_position,
                            "total_positions": positions.len(),
                            "frames": completed_frames,
                        }),
                        None,
                        &now_text,
                    )?;
                    crate::storage::db::map_db("transaction commit", tx.commit())?;
                }
                crate::process::fault::trigger("media_index.after_chunk");
            }
        }
        // Ensure the final checkpoint is marked done even when all frames were
        // skipped due to extraction failures.
        check_cancel(ctx.state, ctx.job_id)?;
        let now_text = now_rfc3339();
        {
            let mut conn = ctx.state.db.lock();
            let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
            if crate::jobs::is_cancel_requested_in_tx(&tx, ctx.job_id)? {
                return Err(crate::jobs::job_cancelled_error(ctx.job_id));
            }
            save_checkpoint(
                &tx,
                &ctx.version.version_id,
                "frames",
                Some(&track.track_id),
                Some(0),
                track.duration_ms,
                "done",
                &json!({
                    "resume_digest": ctx.digest,
                    "next_position": positions.len(),
                    "total_positions": positions.len(),
                    "frames": completed_frames,
                }),
                None,
                &now_text,
            )?;
            crate::storage::db::map_db("transaction commit", tx.commit())?;
        }
        stage_frames = stage_frames.saturating_add(completed_frames);
    }
    ctx.stages.push(stage_result(
        "frames",
        if stage_failed { "partial" } else { "done" },
        0,
        stage_frames,
        &stage_warnings,
    ));
    Ok(())
}

fn wav_peaks(bytes: &[u8], buckets: usize) -> Vec<f32> {
    // Parse RIFF chunks to find the PCM `data` payload.
    let mut data_start = 44usize;
    let mut data_end = bytes.len();
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" {
        let mut offset = 12usize;
        while offset + 8 <= bytes.len() {
            let id = &bytes[offset..offset + 4];
            let size = u32::from_le_bytes([
                bytes[offset + 4],
                bytes[offset + 5],
                bytes[offset + 6],
                bytes[offset + 7],
            ]) as usize;
            let payload = offset + 8;
            if id == b"data" {
                data_start = payload;
                data_end = payload.saturating_add(size).min(bytes.len());
                break;
            }
            offset = payload.saturating_add(size + (size % 2));
        }
    }
    if data_end <= data_start {
        return vec![0.0; buckets];
    }
    let samples: Vec<i16> = bytes[data_start..data_end]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|chunk| i16::from_le_bytes(*chunk))
        .collect();
    if samples.is_empty() {
        return vec![0.0; buckets];
    }
    let mut peaks = vec![0.0f32; buckets];
    for (index, sample) in samples.iter().enumerate() {
        let bucket = index * buckets / samples.len();
        let amplitude = (*sample as f32 / 32768.0).abs();
        if amplitude > peaks[bucket] {
            peaks[bucket] = amplitude;
        }
    }
    peaks
}

fn index_audio_waveforms(ctx: &mut IndexContext<'_>) -> Result<(), ApiError> {
    let audio_tracks: Vec<TimedTrackView> = ctx
        .tracks
        .iter()
        .filter(|track| track.kind == TimedTrackKind::Audio)
        .cloned()
        .collect();
    if audio_tracks.is_empty() {
        return Ok(());
    }
    let mut stage_warnings = Vec::new();
    let mut stage_failed = false;
    for track in audio_tracks {
        check_cancel(ctx.state, ctx.job_id)?;
        let resumed = {
            let conn = ctx.state.db.lock();
            load_checkpoint(
                &conn,
                &ctx.version.version_id,
                "audio_waveform",
                Some(&track.track_id),
            )?
        };
        if let Some(checkpoint) = &resumed {
            if checkpoint.view.status == "done" && checkpoint_matches(checkpoint, &ctx.digest) {
                continue;
            }
            if checkpoint.view.status == "failed"
                && checkpoint_matches(checkpoint, &ctx.digest)
                && checkpoint.view.cursor.get("reason").and_then(Value::as_str)
                    == Some("tool_missing")
                && !ctx.tools.ffmpeg_available()
            {
                ctx.tool_missing = true;
                let warning = warning_with(
                    "tool_missing",
                    "ffmpeg is not available; waveform extraction was skipped",
                    json!({"tool": "ffmpeg", "track_id": track.track_id}),
                );
                ctx.warnings.push(warning.clone());
                stage_warnings.push(warning);
                stage_failed = true;
                continue;
            }
        }
        if !ctx.tools.ffmpeg_available() {
            ctx.tool_missing = true;
            let warning = warning_with(
                "tool_missing",
                "ffmpeg is not available; waveform extraction was skipped",
                json!({"tool": "ffmpeg", "track_id": track.track_id}),
            );
            ctx.warnings.push(warning.clone());
            stage_warnings.push(warning);
            stage_failed = true;
            let now_text = now_rfc3339();
            let conn = ctx.state.db.lock();
            save_checkpoint(
                &conn,
                &ctx.version.version_id,
                "audio_waveform",
                Some(&track.track_id),
                None,
                None,
                "failed",
                &json!({"resume_digest": ctx.digest, "reason": "tool_missing"}),
                None,
                &now_text,
            )?;
            continue;
        }
        let window_end = track
            .duration_ms
            .filter(|value| *value > 0)
            .unwrap_or(WAVEFORM_WINDOW_MS)
            .min(WAVEFORM_WINDOW_MS);
        let bytes = match crate::timed::extract_audio_wav(
            &ctx.blob_path,
            &track,
            0,
            window_end,
            16_000,
            1,
            &ctx.tools,
            &ctx.temp_dir,
        ) {
            Ok(bytes) => bytes,
            Err(error) => {
                let warning = warning_with(
                    "waveform_extraction_failed",
                    "audio waveform extraction failed; skipped",
                    json!({"track_id": track.track_id, "reason": error.details.get("reason")}),
                );
                ctx.warnings.push(warning.clone());
                stage_warnings.push(warning);
                stage_failed = true;
                let now_text = now_rfc3339();
                let conn = ctx.state.db.lock();
                save_checkpoint(
                    &conn,
                    &ctx.version.version_id,
                    "audio_waveform",
                    Some(&track.track_id),
                    Some(0),
                    Some(window_end),
                    "failed",
                    &json!({"resume_digest": ctx.digest, "reason": "extract_failed"}),
                    None,
                    &now_text,
                )?;
                continue;
            }
        };
        let peaks = wav_peaks(&bytes, WAVEFORM_BUCKETS);
        let manifest = json!({
            "asset_id": ctx.asset.asset_id,
            "version_id": ctx.version.version_id,
            "track_id": track.track_id,
            "window_start_ms": 0,
            "window_end_ms": window_end,
            "bucket_count": WAVEFORM_BUCKETS,
            "peaks": peaks,
            "bytes": bytes.len(),
            "sha256": sha256_hex(&bytes),
        });
        let output_digest = sha256_hex(crate::storage::store::canonical_json(&manifest).as_bytes());
        let cache_key = format!(
            "wf_{}",
            sha256_hex(
                format!(
                    "{}|{}|{}|{}|{}",
                    ctx.version.version_id, track.track_id, 0, window_end, ctx.digest
                )
                .as_bytes()
            )
        );
        let relative_path = format!("waveforms/{cache_key}.json");
        let cache_path = ctx
            .state
            .library
            .root()
            .join("derived")
            .join(&relative_path);
        if let Some(parent) = cache_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        crate::storage::fsutil::write_atomic_private(
            &cache_path,
            crate::storage::store::canonical_json(&manifest).as_bytes(),
        )
        .map_err(|error| crate::storage::db::internal_error("waveform cache", error))?;
        check_cancel(ctx.state, ctx.job_id)?;
        let now_text = now_rfc3339();
        {
            let mut conn = ctx.state.db.lock();
            let tx = crate::storage::db::map_db("transaction begin", conn.transaction())?;
            if crate::jobs::is_cancel_requested_in_tx(&tx, ctx.job_id)? {
                return Err(crate::jobs::job_cancelled_error(ctx.job_id));
            }
            crate::storage::db::map_db(
                "waveform derived output upsert",
                tx.execute(
                    "INSERT INTO derived_outputs(
                        cache_key, output_kind, asset_id, version_id, processor_id,
                        processor_version, relative_path, content_sha256,
                        generated_at, manifest_json
                     ) VALUES (?1, 'waveform', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                     ON CONFLICT(cache_key) DO UPDATE SET
                        relative_path = excluded.relative_path,
                        content_sha256 = excluded.content_sha256,
                        generated_at = excluded.generated_at,
                        manifest_json = excluded.manifest_json",
                    params![
                        cache_key,
                        ctx.asset.asset_id,
                        ctx.version.version_id,
                        MEDIA_INDEX_PROCESSOR_ID,
                        MEDIA_INDEX_PROCESSOR_VERSION,
                        relative_path,
                        output_digest,
                        now_text,
                        crate::storage::store::canonical_json(&manifest),
                    ],
                ),
            )?;
            save_checkpoint(
                &tx,
                &ctx.version.version_id,
                "audio_waveform",
                Some(&track.track_id),
                Some(0),
                Some(window_end),
                "done",
                &json!({
                    "resume_digest": ctx.digest,
                    "window_end_ms": window_end,
                    "peaks": WAVEFORM_BUCKETS,
                }),
                Some(&output_digest),
                &now_text,
            )?;
            crate::storage::db::map_db("transaction commit", tx.commit())?;
        }
        let delay = crate::process::fault::media_index_audio_delay();
        if !delay.is_zero() {
            std::thread::sleep(delay);
        }
    }
    ctx.stages.push(stage_result(
        "audio_waveform",
        if stage_failed { "partial" } else { "done" },
        0,
        0,
        &stage_warnings,
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_frame(index: usize, keyframe: bool) -> crate::timed::StoredMediaFrame {
        crate::timed::StoredMediaFrame {
            track_id: "v0".to_string(),
            frame_key: format!("f{:04}", index),
            decode_index: index as u32,
            source_pts_ticks: index as i64 * 100,
            duration_ticks: Some(100),
            keyframe,
            sample_roles: Vec::new(),
            width: Some(16),
            height: Some(16),
            display_width: Some(16),
            display_height: Some(16),
            rotation: Some(0),
            sar: None,
            pixel_sha256: None,
            png_cache_key: None,
        }
    }

    #[test]
    fn storyboard_sampling_prefers_keyframes_within_budget() {
        let frames: Vec<_> = (0..100).map(|i| sample_frame(i, false)).collect();
        let uniform = select_sample_positions(&frames);
        assert_eq!(uniform.len(), MAX_SAMPLE_FRAMES);
        assert_eq!(uniform.first(), Some(&0));
        assert_eq!(uniform.last(), Some(&99));

        let mut with_keyframes: Vec<_> = (0..100).map(|i| sample_frame(i, false)).collect();
        for index in [5, 12, 33, 47, 58, 74, 90] {
            with_keyframes[index].keyframe = true;
        }
        let selected = select_sample_positions(&with_keyframes);
        assert_eq!(selected.len(), MAX_SAMPLE_FRAMES);
        for index in [5, 12, 33, 47, 58, 74, 90] {
            assert!(
                selected.contains(&index),
                "missing keyframe {index}: {selected:?}"
            );
        }
        assert_eq!(selected, select_sample_positions(&with_keyframes));
        assert!(selected.windows(2).all(|pair| pair[0] < pair[1]));

        let mut dense_keyframes: Vec<_> = (0..100).map(|i| sample_frame(i, i % 2 == 0)).collect();
        dense_keyframes[0].keyframe = false;
        let dense = select_sample_positions(&dense_keyframes);
        assert_eq!(dense.len(), MAX_SAMPLE_FRAMES);
        assert!(
            dense.iter().all(|index| dense_keyframes[*index].keyframe),
            "{dense:?}"
        );

        let short: Vec<_> = (0..10).map(|i| sample_frame(i, i == 4)).collect();
        assert_eq!(select_sample_positions(&short), (0..10).collect::<Vec<_>>());
    }
}
