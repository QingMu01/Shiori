//! Consistent snapshots of queued units before a provider call.

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use shiori_api::{ApiError, AssetClass, TaskKind};

use super::index_head::{EffectiveProvider, resolve_unit_provider};
use super::policy::parse_task_kind;
use super::semantic::semantic_plan;
use super::settle::unit_outcome;
use super::text_input::{ocr_digest_for, text_digest_for, visual_digest_for};
use super::timed_units::{
    applicable_timed_frames, timed_frame_digest_for, transcription_digest_for,
    transcription_segment_for_key, transcription_segments,
};
use super::units::applicable_frames;
use super::{unit_error, unit_error_json};
use crate::assets::{AssetRow, VersionRow};
use crate::db;
use crate::jobs::{self};

// ---------------------------------------------------------------------------
// Background scheduler
// ---------------------------------------------------------------------------
#[derive(Debug, Clone)]
pub(super) struct UnitSnapshot {
    pub(super) unit_id: i64,
    pub(super) task_kind: TaskKind,
    pub(super) asset_id: String,
    pub(super) version_id: String,
    pub(super) frame_key: String,
    pub(super) input_digest: String,
    pub(super) status: String,
    pub(super) wait_reason: Option<String>,
    pub(super) error_json: Option<String>,
    pub(super) provider_id: Option<String>,
    pub(super) model: Option<String>,
    pub(super) model_version: Option<String>,
    pub(super) provider_pinned: bool,
    pub(super) job_id: Option<String>,
}

pub(super) fn load_unit_by_id(
    conn: &Connection,
    unit_id: i64,
) -> Result<Option<UnitSnapshot>, ApiError> {
    db::map_db(
        "analysis unit snapshot",
        conn.query_row(
            "SELECT unit_id, task_kind, asset_id, version_id, frame_key, input_digest,
                    status, wait_reason, error_json, provider_id, model,
                    model_version, job_id, provider_pinned
             FROM analysis_units WHERE unit_id = ?1",
            params![unit_id],
            |row| {
                let task_text: String = row.get(1)?;
                Ok((
                    row.get::<_, i64>(0)?,
                    task_text,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                    row.get::<_, String>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    row.get::<_, Option<String>>(10)?,
                    row.get::<_, Option<String>>(11)?,
                    row.get::<_, Option<String>>(12)?,
                    row.get::<_, i64>(13)?,
                ))
            },
        )
        .optional(),
    )?
    .map(
        |(
            unit_id,
            task_text,
            asset_id,
            version_id,
            frame_key,
            input_digest,
            status,
            wait_reason,
            error_json,
            provider_id,
            model,
            model_version,
            job_id,
            provider_pinned,
        )| {
            let task_kind = parse_task_kind(&task_text).unwrap_or(TaskKind::SemanticAnalysis);
            Ok(UnitSnapshot {
                unit_id,
                task_kind,
                asset_id,
                version_id,
                frame_key,
                input_digest,
                status,
                wait_reason,
                error_json,
                provider_id,
                model,
                model_version,
                provider_pinned: provider_pinned != 0,
                job_id,
            })
        },
    )
    .transpose()
}

pub(super) fn resolve_snapshot_provider(
    conn: &Connection,
    unit: &UnitSnapshot,
) -> Result<EffectiveProvider, ApiError> {
    resolve_unit_provider(
        conn,
        unit.task_kind,
        unit.provider_pinned,
        unit.provider_id.as_deref(),
        unit.model.as_deref(),
        unit.model_version.as_deref(),
    )
}

pub(super) fn fail_pinned_provider_changed(
    conn: &Connection,
    unit: &UnitSnapshot,
    now_text: &str,
) -> Result<(), ApiError> {
    let error = unit_error(
        "provider_changed",
        "pinned provider identity changed or unavailable",
    );
    db::map_db(
        "pinned analysis unit fail",
        conn.execute(
            "UPDATE analysis_units
             SET status = 'failed', wait_reason = NULL, error_json = ?1,
                 finished_at = ?2, updated_at = ?2
             WHERE unit_id = ?3 AND status = 'queued'",
            params![unit_error_json(&error), now_text, unit.unit_id],
        ),
    )?;
    let outcome_value = unit_outcome(
        &unit.asset_id,
        &unit.version_id,
        &unit.frame_key,
        Some(unit.unit_id),
        "failed",
        None,
        Some(&error),
        unit.provider_id.as_deref(),
        unit.model.as_deref(),
    );
    jobs::mark_items_for_unit(
        conn,
        unit.unit_id.max(0) as u64,
        "failed",
        &outcome_value,
        now_text,
    )?;
    Ok(())
}

pub(super) fn current_unit_digest(
    conn: &Connection,
    task: TaskKind,
    asset: &AssetRow,
    version: &VersionRow,
    frame_key: &str,
    provider: &EffectiveProvider,
) -> Result<Option<String>, ApiError> {
    match task {
        TaskKind::SemanticAnalysis => {
            let plan = semantic_plan(version)?;
            Ok(plan
                .segments
                .into_iter()
                .find(|segment| segment.key == frame_key)
                .map(|segment| segment.input_digest))
        }
        TaskKind::TextEmbedding => {
            if !frame_key.is_empty() {
                return Ok(None);
            }
            Ok(Some(text_digest_for(conn, asset, version)?))
        }
        TaskKind::VisualEmbedding | TaskKind::Ocr => {
            let identity = provider.identity();
            if asset.asset_class == AssetClass::TimedMedia {
                let Some(timed) = applicable_timed_frames(conn, &version.version_id)?
                    .into_iter()
                    .find(|timed| timed.analysis_key() == frame_key)
                else {
                    return Ok(None);
                };
                return Ok(Some(timed_frame_digest_for(
                    &version.version_id,
                    &timed.track,
                    &timed.frame,
                    &identity,
                )));
            }
            let Some(frame) = applicable_frames(version)
                .into_iter()
                .find(|frame| frame.key == frame_key)
            else {
                return Ok(None);
            };
            if task == TaskKind::Ocr {
                Ok(Some(ocr_digest_for(version, &frame, &identity)?))
            } else {
                Ok(Some(visual_digest_for(version, &frame, &identity)?))
            }
        }
        TaskKind::Transcription => {
            let Some(segment) =
                transcription_segment_for_key(&transcription_segments(conn, version)?, frame_key)
            else {
                return Ok(None);
            };
            Ok(Some(transcription_digest_for(
                version,
                &segment.track,
                segment.start_ms,
                segment.end_ms,
                &provider.identity(),
            )))
        }
        TaskKind::QueryEmbedding | TaskKind::MultimodalRerank | TaskKind::Unknown => Ok(None),
    }
}
