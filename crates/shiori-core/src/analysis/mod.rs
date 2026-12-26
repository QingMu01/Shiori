//! Model provider configuration, derived semantic/vector storage, analysis
//! batches, coverage and the background scheduling engine (contract §7.6,
//! §8.20–§8.23).
//!
//! The module is split by stage: configuration (`providers`, `policy`), index
//! generations (`index_head`, `switch*`, `index_*`), unit planning (`units`,
//! `unit_queue`, `batch`), scheduling (`scheduler`), provider calls
//! (`prepare`, `http`, `validate`, `call`, `settle`, `query`) and reporting.
//! This file holds the error constructors and flags shared by every stage and
//! re-exports the entry points other modules call (`crate::analysis::X`).

mod auto_enqueue;
mod batch;
mod call;
mod http;
mod index_compare;
mod index_head;
mod index_status;
mod jobs;
mod policy;
mod prepare;
mod providers;
mod query;
mod report;
mod scheduler;
mod semantic;
mod settle;
mod switch;
mod switch_apply;
mod text_input;
mod timed_units;
mod unit_queue;
mod unit_snapshot;
mod units;
mod validate;

use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;
use serde_json::Value;
use shiori_api::{AnalysisUnitError, ApiError};

pub(crate) use self::auto_enqueue::{
    on_media_index_ready_tx, on_metadata_updated_tx, on_version_created_tx,
};
pub(crate) use self::batch::{batch_preview, batch_submit};
pub(crate) use self::index_compare::index_compare;
pub(crate) use self::index_head::{
    IndexHeadRow, capabilities, effective_provider_view, identity_supports, list_index_heads,
    provider_identity_state,
};
pub(crate) use self::index_status::index_status;
pub(crate) use self::jobs::{finalize_cancelled_analysis_job_tx, recover_analysis};
pub(crate) use self::policy::{policy_get, policy_list, policy_set};
pub(crate) use self::providers::{
    provider_list, provider_remove, provider_set, settings_get, settings_set,
};
pub(crate) use self::query::{QueryModality, QueryOutcome, RerankFrame, query_provider};
pub(crate) use self::report::{coverage, usage};
pub(crate) use self::scheduler::spawn_scheduler;
pub(crate) use self::semantic::{
    SemanticEvidence, current_semantic_evidence, current_semantic_evidence_for_identity,
    rerank_enabled,
};
pub(crate) use self::switch::{switch_preview, switch_submit};
pub(crate) use self::switch_apply::{switch_activate, switch_rollback};
pub(crate) use self::text_input::{OcrTextEntry, text_digest_for, visual_digest_for};
pub(crate) use self::timed_units::{
    applicable_timed_frames, timed_analysis_frame_key, timed_frame_digest_for,
};
pub(crate) use self::units::{
    applicable_frames, current_ocr_entries, current_ocr_entries_for_identity,
    current_ocr_frame_count,
};

static ANALYSIS_DIRTY: AtomicBool = AtomicBool::new(true);

/// Marks queued/scheduled analysis work as needing a refresh pass.
pub(crate) fn mark_analysis_dirty() {
    ANALYSIS_DIRTY.store(true, Ordering::SeqCst);
}

pub(super) fn take_analysis_dirty() -> bool {
    ANALYSIS_DIRTY.swap(false, Ordering::SeqCst)
}

pub(super) fn unit_error(reason: &str, message: impl Into<String>) -> AnalysisUnitError {
    AnalysisUnitError {
        reason: reason.to_string(),
        message: message.into(),
        http_status: None,
    }
}

pub(super) fn unit_error_with_status(
    reason: &str,
    message: impl Into<String>,
    status: u16,
) -> AnalysisUnitError {
    AnalysisUnitError {
        reason: reason.to_string(),
        message: message.into(),
        http_status: Some(status),
    }
}

pub(super) fn unit_error_json(error: &AnalysisUnitError) -> String {
    serde_json::to_string(error).unwrap_or_else(|_| format!("{{\"reason\":\"{}\"}}", error.reason))
}

pub(super) fn decode_unit_error(raw: Option<&str>) -> Option<AnalysisUnitError> {
    let text = raw?;
    serde_json::from_str::<AnalysisUnitError>(text).ok()
}

pub(super) fn invalid(field: &str, reason: &str, message: impl Into<String>) -> ApiError {
    crate::process::params::invalid_params(message)
        .with_detail("field", field)
        .with_detail("reason", reason)
}

pub(super) fn serialize_value<T: Serialize>(value: &T) -> Result<Value, ApiError> {
    serde_json::to_value(value).map_err(|error| crate::storage::db::internal_error("encode", error))
}

pub(crate) type ProviderIdentity = (String, String, String);

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rusqlite::{Connection, params};
    use shiori_api::{
        ActorKind, ActorRef, AssetClass, FieldSource, FieldSourceKind, FileRole, FrameMapView,
        FrameStructureMode, FrameStructureSummary, FrameView, MetadataFields, Rect, TaskKind,
        TechnicalFacts,
    };

    use super::http::{HttpError, MAX_RESPONSE_BYTES, decode_chunked};
    use super::scheduler::{QUEUED_SCAN_BATCH, try_reserve_next};
    use super::semantic::semantic_plan;
    use crate::assets;
    use crate::library::Library;
    use crate::process::quota::QuotaTracker;
    use crate::process::shutdown::Shutdown;
    use crate::process::state::CoreState;
    use crate::storage::time::now_rfc3339;

    fn assert_protocol(result: Result<Vec<u8>, HttpError>, label: &str) {
        match result {
            Err(HttpError::Protocol) => {}
            other => panic!("{label}: expected Protocol, got {other:?}"),
        }
    }

    fn assert_too_large(result: Result<Vec<u8>, HttpError>, label: &str) {
        match result {
            Err(HttpError::ResponseTooLarge) => {}
            other => panic!("{label}: expected ResponseTooLarge, got {other:?}"),
        }
    }

    #[test]
    fn decode_chunked_accepts_valid_chunks_and_rejects_malicious_input() {
        assert_eq!(
            decode_chunked(b"4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n").unwrap(),
            b"Wikipedia"
        );
        assert_eq!(decode_chunked(b"0\r\n\r\n").unwrap(), b"");

        assert_protocol(decode_chunked(b""), "empty");
        assert_protocol(decode_chunked(b"zz\r\nabc\r\n"), "invalid hex");
        assert_protocol(decode_chunked(b"5\r\nab\r\n"), "truncated chunk data");
        assert_protocol(decode_chunked(b"5\r\nabcdeX\r\n"), "missing chunk CRLF");
        assert_protocol(decode_chunked(b"4\r\nabcd"), "missing terminator");
        assert_too_large(
            decode_chunked(b"ffffffffffffffff\r\n"),
            "chunk size overflow",
        );
        let oversized = format!("{:x}\r\n", MAX_RESPONSE_BYTES + 1);
        assert_too_large(
            decode_chunked(oversized.as_bytes()),
            "chunk larger than response limit",
        );
    }

    fn insert_synthetic_version(
        conn: &Connection,
        asset_id: &str,
        version_id: &str,
        frame_count: u32,
        frame_size: u32,
        now_text: &str,
    ) {
        let frames: Vec<FrameView> = (0..frame_count)
            .map(|index| FrameView {
                key: format!("f{index:05}"),
                index,
                source_file: FileRole::Primary,
                source_file_ordinal: 0,
                rect: Rect {
                    x: 0,
                    y: 0,
                    width: frame_size,
                    height: frame_size,
                },
                empty: false,
                rotated: None,
                trim: None,
                source_size: None,
                pivot: None,
            })
            .collect();
        let frame_map = FrameMapView {
            mode: FrameStructureMode::Explicit,
            grid: None,
            frames,
        };
        let summary = FrameStructureSummary {
            mode: FrameStructureMode::Explicit,
            slot_count: frame_count,
            empty_slot_count: 0,
            cell_width: Some(frame_size),
            cell_height: Some(frame_size),
            playback_frame_count: None,
            fps: None,
            frame_durations_ms: None,
            total_duration_ms: None,
            loop_play: None,
            default_sequence: None,
        };
        let technical_facts = TechnicalFacts {
            mime: "image/png".to_string(),
            size_bytes: 0,
            sha256: "0".repeat(64),
            source_width: frame_size,
            source_height: frame_size,
            has_alpha_channel: false,
            total_pixel_count: u64::from(frame_size) * u64::from(frame_size),
            transparent_pixel_count: 0,
            is_fully_opaque: true,
        };
        let created_by = ActorRef {
            kind: ActorKind::System,
            principal_id: None,
            session_id: None,
        };
        let field_source = FieldSource {
            kind: FieldSourceKind::Import,
            principal_id: None,
            session_id: None,
            adapter: None,
            written_at: now_text.to_string(),
            based_on_version_id: None,
            review_status: None,
            reviewed_at: None,
            reviewer_id: None,
            policy: None,
            promotion_batch: None,
        };
        assets::insert_initial_asset(
            conn,
            asset_id,
            version_id,
            AssetClass::FrameSequence,
            "/",
            &MetadataFields::default(),
            now_text,
            &created_by,
            &[],
            &technical_facts,
            &frame_map,
            &[],
            None,
            &summary,
            &field_source,
            None,
        )
        .expect("insert synthetic asset");
    }

    fn insert_queued_semantic_unit(
        conn: &Connection,
        asset_id: &str,
        version_id: &str,
        frame_key: &str,
        now_text: &str,
    ) {
        conn.execute(
            "INSERT INTO analysis_units(
                task_kind, asset_id, version_id, frame_key, input_digest,
                trigger, status, wait_reason, attempts, error_json,
                provider_id, model, model_version, job_id,
                created_at, updated_at, started_at, finished_at
             ) VALUES ('semantic_analysis', ?1, ?2, ?3, 'pending-digest',
                       'manual', 'queued', NULL, 0, NULL,
                       'stub', 'stub-model', 'stub-v1', NULL,
                       ?4, ?4, NULL, NULL)",
            params![asset_id, version_id, frame_key, now_text],
        )
        .expect("insert queued semantic unit");
    }

    #[test]
    fn dispatch_scan_skips_blocked_semantic_segments_beyond_first_page() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let library_dir = tmp.path().join("library");
        let (library, database) =
            Library::open_or_init(&library_dir).expect("open temporary library");
        let state = CoreState {
            library,
            db: database,
            runtime_dir: tmp.path().join("runtime"),
            admin_token: String::new(),
            started_at: now_rfc3339(),
            shutdown: Arc::new(Shutdown::default()),
            quota: QuotaTracker::default(),
            data_listen: None,
            admin_listen: None,
        };
        let now_text = now_rfc3339();
        let blocked_version_asset = "asset-blocked";
        let blocked_version_id = "version-blocked";
        let ready_asset = "asset-ready";
        let ready_version_id = "version-ready";
        let blocked_count = {
            let conn = state.db.lock();
            // Near-limit source frames (8000×8000) exceed the semantic preview
            // budget even as a single cell, forcing one frame per segment so
            // the scan spans multiple pages.
            insert_synthetic_version(
                &conn,
                blocked_version_asset,
                blocked_version_id,
                203,
                8000,
                &now_text,
            );
            insert_synthetic_version(&conn, ready_asset, ready_version_id, 1, 16, &now_text);
            conn.execute(
                "INSERT INTO analysis_providers(
                    provider_id, kind, endpoint, model, version, capabilities_json,
                    cost_cents_per_call, api_key_env, enabled, created_at, updated_at
                 ) VALUES (
                    'stub', 'http_json', 'http://127.0.0.1:9', 'stub-model', 'stub-v1',
                    '[\"semantic_analysis\"]', 0, NULL, 1, ?1, ?1
                 )",
                params![now_text],
            )
            .expect("insert provider");
            conn.execute(
                "UPDATE analysis_policies
                 SET enabled = 1, trigger = 'manual', windows_json = NULL,
                     provider_id = 'stub', outbound_authorized = 1, updated_at = ?1
                 WHERE task_kind = 'semantic_analysis'",
                params![now_text],
            )
            .expect("enable semantic policy");
            conn.execute(
                "UPDATE analysis_settings
                 SET max_concurrency = 2, daily_budget_cents = 1000, updated_at = ?1
                 WHERE id = 1",
                params![now_text],
            )
            .expect("configure analysis settings");
            let blocked_row = assets::load_version(&conn, blocked_version_id)
                .expect("load blocked version")
                .expect("blocked version row");
            let plan = semantic_plan(&blocked_row).expect("blocked semantic plan");
            let blocked_keys: Vec<String> = plan
                .segments
                .iter()
                .skip(1)
                .map(|segment| segment.key.clone())
                .collect();
            assert!(
                blocked_keys.len() > QUEUED_SCAN_BATCH as usize,
                "expected more than one scan page of blocked segments, got {}",
                blocked_keys.len()
            );
            for key in &blocked_keys {
                insert_queued_semantic_unit(
                    &conn,
                    blocked_version_asset,
                    blocked_version_id,
                    key,
                    &now_text,
                );
            }
            insert_queued_semantic_unit(&conn, ready_asset, ready_version_id, "", &now_text);
            blocked_keys.len()
        };

        let reservation = try_reserve_next(&state)
            .expect("reserve next unit")
            .expect("dispatchable unit behind blocked page must be reserved");
        assert_eq!(reservation.asset_id, ready_asset);
        assert_eq!(reservation.version_id, ready_version_id);
        assert_eq!(reservation.frame_key, "");
        assert_eq!(reservation.task_kind, TaskKind::SemanticAnalysis);

        let second = try_reserve_next(&state).expect("second reserve scan");
        assert!(second.is_none(), "blocked units must remain undispatchable");

        let conn = state.db.lock();
        let (queued_blocked, waited_blocked): (i64, i64) = conn
            .query_row(
                "SELECT COUNT(*), COUNT(wait_reason)
                 FROM analysis_units
                 WHERE asset_id = ?1 AND status = 'queued'",
                params![blocked_version_asset],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("count blocked units");
        assert_eq!(queued_blocked as usize, blocked_count);
        assert_eq!(waited_blocked, 0, "blocked units keep wait_reason NULL");
        let ready_status: String = conn
            .query_row(
                "SELECT status FROM analysis_units WHERE asset_id = ?1",
                params![ready_asset],
                |row| row.get(0),
            )
            .expect("ready unit status");
        assert_eq!(ready_status, "running");
        let (reserved_ready, reserved_blocked): (i64, i64) = conn
            .query_row(
                "SELECT
                    COALESCE(SUM(CASE WHEN asset_id = ?1 THEN 1 ELSE 0 END), 0),
                    COALESCE(SUM(CASE WHEN asset_id = ?2 THEN 1 ELSE 0 END), 0)
                 FROM analysis_usage WHERE status = 'reserved'",
                params![ready_asset, blocked_version_asset],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("reserved usage counts");
        assert_eq!(reserved_ready, 1);
        assert_eq!(reserved_blocked, 0);
    }
}
