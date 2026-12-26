//! Queue bookkeeping: matching, merging and upserting analysis unit rows.

use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};
use shiori_api::ApiError;

use super::units::UnitSpec;

type UnitBrief = (i64, String, Option<String>, String);

pub(super) fn unit_row_id(
    conn: &Connection,
    spec: &UnitSpec,
) -> Result<Option<UnitBrief>, ApiError> {
    crate::storage::db::map_db(
        "analysis unit lookup",
        conn.query_row(
            "SELECT unit_id, status, wait_reason, input_digest FROM analysis_units
             WHERE task_kind = ?1 AND asset_id = ?2 AND version_id = ?3 AND frame_key = ?4
               AND provider_pinned = ?5
             ORDER BY unit_id DESC LIMIT 1",
            params![
                spec.task_kind.as_str(),
                spec.asset_id,
                spec.version_id,
                spec.frame_key,
                i64::from(spec.provider_pinned),
            ],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional(),
    )
}

pub(super) fn matching_inflight_unit(
    conn: &Connection,
    spec: &UnitSpec,
) -> Result<Option<(i64, String)>, ApiError> {
    crate::storage::db::map_db(
        "analysis inflight unit lookup",
        conn.query_row(
            "SELECT unit_id, status FROM analysis_units
             WHERE task_kind = ?1 AND asset_id = ?2 AND version_id = ?3 AND frame_key = ?4
               AND input_digest = ?5 AND status IN ('queued', 'running')
               AND provider_id IS ?6 AND model IS ?7 AND model_version IS ?8
               AND provider_pinned = ?9
             ORDER BY unit_id DESC LIMIT 1",
            params![
                spec.task_kind.as_str(),
                spec.asset_id,
                spec.version_id,
                spec.frame_key,
                spec.input_digest,
                spec.provider_id,
                spec.model,
                spec.model_version,
                i64::from(spec.provider_pinned),
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional(),
    )
}

pub(super) fn matching_failed_unit(
    conn: &Connection,
    spec: &UnitSpec,
) -> Result<Option<i64>, ApiError> {
    crate::storage::db::map_db(
        "analysis failed unit lookup",
        conn.query_row(
            "SELECT unit_id FROM analysis_units
             WHERE task_kind = ?1 AND asset_id = ?2 AND version_id = ?3 AND frame_key = ?4
               AND input_digest = ?5 AND status IN ('failed', 'unknown')
               AND provider_id IS ?6 AND model IS ?7 AND model_version IS ?8
               AND provider_pinned = ?9
             ORDER BY unit_id DESC LIMIT 1",
            params![
                spec.task_kind.as_str(),
                spec.asset_id,
                spec.version_id,
                spec.frame_key,
                spec.input_digest,
                spec.provider_id,
                spec.model,
                spec.model_version,
                i64::from(spec.provider_pinned),
            ],
            |row| row.get(0),
        )
        .optional(),
    )
}

pub(super) fn matching_cancelled_unit(
    conn: &Connection,
    spec: &UnitSpec,
) -> Result<Option<i64>, ApiError> {
    crate::storage::db::map_db(
        "analysis cancelled unit lookup",
        conn.query_row(
            "SELECT unit_id FROM analysis_units
             WHERE task_kind = ?1 AND asset_id = ?2 AND version_id = ?3 AND frame_key = ?4
               AND input_digest = ?5 AND status = 'skipped'
               AND (error_json LIKE '%job_cancelled%'
                    OR error_json LIKE '%provider_changed%')
               AND provider_id IS ?6 AND model IS ?7 AND model_version IS ?8
               AND provider_pinned = ?9
             ORDER BY unit_id DESC LIMIT 1",
            params![
                spec.task_kind.as_str(),
                spec.asset_id,
                spec.version_id,
                spec.frame_key,
                spec.input_digest,
                spec.provider_id,
                spec.model,
                spec.model_version,
                i64::from(spec.provider_pinned),
            ],
            |row| row.get(0),
        )
        .optional(),
    )
}

#[derive(Debug, Clone)]
pub(super) struct LatestUnitRow {
    pub(super) status: String,
    input_digest: String,
    provider_id: Option<String>,
    model: Option<String>,
    model_version: Option<String>,
    error_json: Option<String>,
}

pub(super) fn latest_unit_for_scope(
    conn: &Connection,
    spec: &UnitSpec,
) -> Result<Option<LatestUnitRow>, ApiError> {
    crate::storage::db::map_db(
        "analysis latest unit lookup",
        conn.query_row(
            "SELECT status, input_digest, provider_id, model, model_version, error_json
             FROM analysis_units
             WHERE task_kind = ?1 AND asset_id = ?2 AND version_id = ?3 AND frame_key = ?4
               AND provider_pinned = ?5
             ORDER BY unit_id DESC LIMIT 1",
            params![
                spec.task_kind.as_str(),
                spec.asset_id,
                spec.version_id,
                spec.frame_key,
                i64::from(spec.provider_pinned),
            ],
            |row| {
                Ok(LatestUnitRow {
                    status: row.get(0)?,
                    input_digest: row.get(1)?,
                    provider_id: row.get(2)?,
                    model: row.get(3)?,
                    model_version: row.get(4)?,
                    error_json: row.get(5)?,
                })
            },
        )
        .optional(),
    )
}

impl LatestUnitRow {
    pub(super) fn matches_spec(&self, spec: &UnitSpec) -> bool {
        self.input_digest == spec.input_digest
            && self.provider_id == spec.provider_id
            && self.model == spec.model
            && self.model_version == spec.model_version
    }

    pub(super) fn is_cancelled_or_identity_skip(&self) -> bool {
        self.status == "skipped"
            && self.error_json.as_deref().is_some_and(|error| {
                error.contains("job_cancelled") || error.contains("provider_changed")
            })
    }
}

pub(super) fn matching_active_exact_excluding(
    conn: &Connection,
    spec: &UnitSpec,
    exclude_unit_id: Option<i64>,
) -> Result<Option<(i64, String)>, ApiError> {
    crate::storage::db::map_db(
        "analysis active exact lookup",
        conn.query_row(
            "SELECT unit_id, status FROM analysis_units
             WHERE task_kind = ?1 AND asset_id = ?2 AND version_id = ?3 AND frame_key = ?4
               AND input_digest = ?5 AND status IN ('queued', 'running')
               AND provider_id IS ?6 AND model IS ?7 AND model_version IS ?8
               AND provider_pinned = ?9
               AND (?10 IS NULL OR unit_id != ?10)
             ORDER BY unit_id DESC LIMIT 1",
            params![
                spec.task_kind.as_str(),
                spec.asset_id,
                spec.version_id,
                spec.frame_key,
                spec.input_digest,
                spec.provider_id,
                spec.model,
                spec.model_version,
                i64::from(spec.provider_pinned),
                exclude_unit_id
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional(),
    )
}

pub(super) fn queued_unit_for_scope(
    conn: &Connection,
    spec: &UnitSpec,
) -> Result<Option<i64>, ApiError> {
    queued_unit_for_scope_excluding(conn, spec, None)
}

pub(super) fn queued_unit_for_scope_excluding(
    conn: &Connection,
    spec: &UnitSpec,
    exclude_unit_id: Option<i64>,
) -> Result<Option<i64>, ApiError> {
    crate::storage::db::map_db(
        "analysis queued scope lookup",
        conn.query_row(
            "SELECT unit_id FROM analysis_units
             WHERE task_kind = ?1 AND asset_id = ?2 AND version_id = ?3 AND frame_key = ?4
               AND status = 'queued' AND provider_pinned = ?5
               AND COALESCE(provider_id, '') = COALESCE(?6, '')
               AND COALESCE(model, '') = COALESCE(?7, '')
               AND COALESCE(model_version, '') = COALESCE(?8, '')
               AND (?9 IS NULL OR unit_id != ?9)
             ORDER BY unit_id DESC LIMIT 1",
            params![
                spec.task_kind.as_str(),
                spec.asset_id,
                spec.version_id,
                spec.frame_key,
                i64::from(spec.provider_pinned),
                spec.provider_id,
                spec.model,
                spec.model_version,
                exclude_unit_id,
            ],
            |row| row.get(0),
        )
        .optional(),
    )
}

pub(super) fn merge_unit_into(
    conn: &Connection,
    from_unit_id: i64,
    to_unit_id: i64,
    now_text: &str,
) -> Result<(), ApiError> {
    if from_unit_id == to_unit_id {
        return Ok(());
    }
    let mut statement = crate::storage::db::map_db(
        "merged unit jobs prepare",
        conn.prepare(
            "SELECT DISTINCT job_id FROM job_items WHERE unit_id = ?1 ORDER BY job_id ASC",
        ),
    )?;
    let job_ids = statement
        .query_map(params![from_unit_id], |row| row.get::<_, String>(0))
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>());
    let job_ids = crate::storage::db::map_db("merged unit jobs", job_ids)?;
    drop(statement);
    crate::storage::db::map_db(
        "job items retarget unit",
        conn.execute(
            "UPDATE job_items SET unit_id = ?1, updated_at = ?2 WHERE unit_id = ?3",
            params![to_unit_id, now_text, from_unit_id],
        ),
    )?;
    crate::storage::db::map_db(
        "duplicate unit delete",
        conn.execute(
            "DELETE FROM analysis_units WHERE unit_id = ?1",
            params![from_unit_id],
        ),
    )?;
    for job_id in job_ids {
        let active: Option<i64> = crate::storage::db::map_db(
            "merged unit job status",
            conn.query_row(
                "SELECT 1 FROM jobs WHERE job_id = ?1 AND status IN ('queued', 'running')",
                params![job_id],
                |row| row.get(0),
            )
            .optional(),
        )?;
        if active.is_some() {
            crate::jobs::refresh_job_progress(conn, &job_id, now_text)?;
        }
    }
    Ok(())
}

pub(super) fn upsert_queued_for_spec(
    conn: &Connection,
    spec: &UnitSpec,
    trigger: &str,
    wait_reason: Option<&str>,
    job_id: Option<&str>,
    now_text: &str,
) -> Result<i64, ApiError> {
    if let Some((existing_id, status)) = matching_inflight_unit(conn, spec)? {
        if let Some(queued_id) = queued_unit_for_scope(conn, spec)?
            && queued_id != existing_id
        {
            merge_unit_into(conn, queued_id, existing_id, now_text)?;
        }
        if status == "queued" && job_id.is_some() {
            crate::storage::db::map_db(
                "analysis unit reuse update",
                conn.execute(
                    "UPDATE analysis_units
                     SET trigger = ?1, wait_reason = ?2, job_id = COALESCE(?3, job_id),
                         updated_at = ?4
                     WHERE unit_id = ?5 AND status = 'queued'",
                    params![trigger, wait_reason, job_id, now_text, existing_id],
                ),
            )?;
        }
        return Ok(existing_id);
    }
    if let Some(queued_id) = queued_unit_for_scope(conn, spec)? {
        crate::storage::db::map_db(
            "analysis queued unit retarget",
            conn.execute(
                "UPDATE analysis_units
                 SET input_digest = ?1, provider_id = ?2, model = ?3, model_version = ?4,
                     provider_pinned = ?10,
                     trigger = CASE WHEN ?5 = 'manual' THEN 'manual' ELSE trigger END,
                     wait_reason = ?6, error_json = NULL, finished_at = NULL,
                     started_at = NULL, job_id = COALESCE(?7, job_id), updated_at = ?8
                 WHERE unit_id = ?9 AND status = 'queued'",
                params![
                    spec.input_digest,
                    spec.provider_id,
                    spec.model,
                    spec.model_version,
                    trigger,
                    wait_reason,
                    job_id,
                    now_text,
                    queued_id,
                    i64::from(spec.provider_pinned),
                ],
            ),
        )?;
        return Ok(queued_id);
    }
    crate::storage::db::map_db(
        "analysis unit insert",
        conn.execute(
            "INSERT INTO analysis_units(
                task_kind, asset_id, version_id, frame_key, input_digest,
                trigger, status, wait_reason, attempts, error_json,
                provider_id, model, model_version, job_id,
                created_at, updated_at, started_at, finished_at, provider_pinned
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'queued', ?7, 0, NULL,
                       ?8, ?9, ?10, ?11, ?12, ?12, NULL, NULL, ?13)",
            params![
                spec.task_kind.as_str(),
                spec.asset_id,
                spec.version_id,
                spec.frame_key,
                spec.input_digest,
                trigger,
                wait_reason,
                spec.provider_id,
                spec.model,
                spec.model_version,
                job_id,
                now_text,
                i64::from(spec.provider_pinned),
            ],
        ),
    )?;
    crate::storage::db::map_db(
        "analysis unit id read",
        conn.query_row("SELECT last_insert_rowid()", [], |row| row.get(0)),
    )
}
