use super::support::*;
use super::*;

#[test]
fn analysis_provider_settings_policy_and_batch_dtos_roundtrip() {
    let params: SetAnalysisProviderParams = roundtrip(json!({
        "provider_id": "stub",
        "kind": "http_json",
        "endpoint": "http://127.0.0.1:9000/v1",
        "model": "vision-model",
        "version": "2026-01",
        "capabilities": ["semantic_analysis", "visual_embedding", "ocr"],
        "cost_cents_per_call": 2,
        "api_key_env": "SHIORI_PROVIDER_KEY",
        "enabled": true
    }));
    assert_eq!(params.capabilities.len(), 3);
    assert_eq!(params.capabilities[2], TaskKind::Ocr);

    let provider: SetAnalysisProviderResult = roundtrip(json!({
        "provider": {
            "provider_id": "stub",
            "kind": "http_json",
            "endpoint": "http://127.0.0.1:9000/v1",
            "model": "vision-model",
            "version": "2026-01",
            "capabilities": ["semantic_analysis", "visual_embedding"],
            "cost_cents_per_call": 2,
            "api_key_env": "SHIORI_PROVIDER_KEY",
            "enabled": true,
            "updated_at": "2026-12-17T10:00:00Z"
        }
    }));
    assert_eq!(provider.provider.model, "vision-model");

    let _: ListAnalysisProvidersResult = roundtrip(json!({
        "providers": [{
            "provider_id": "stub",
            "kind": "http_json",
            "endpoint": "http://127.0.0.1:9000/v1",
            "model": "vision-model",
            "version": "2026-01",
            "capabilities": ["semantic_analysis"],
            "cost_cents_per_call": 2,
            "enabled": false,
            "updated_at": "2026-12-17T10:00:00Z"
        }]
    }));
    let _: RemoveAnalysisProviderParams = roundtrip(json!({ "provider_id": "stub" }));
    let _: RemoveAnalysisProviderResult =
        roundtrip(json!({ "provider_id": "stub", "removed": true }));

    let _: AnalysisSettings = roundtrip(json!({
        "timezone": "+08:00",
        "daily_budget_cents": 10,
        "max_concurrency": 3
    }));
    let _: SetAnalysisSettingsParams = roundtrip(json!({
        "timezone": "UTC",
        "daily_budget_cents": 0,
        "max_concurrency": 1
    }));

    let policy: AnalysisPolicy = roundtrip(json!({
        "task_kind": "visual_embedding",
        "enabled": true,
        "trigger": "scheduled",
        "windows": [{ "start_local": "01:00", "end_local": "03:00" }],
        "provider_id": "stub",
        "outbound_authorized": true
    }));
    assert_eq!(policy.trigger, AnalysisTrigger::Scheduled);
    let _: AnalysisPolicy = roundtrip(json!({
        "task_kind": "semantic_analysis",
        "enabled": true,
        "trigger": "manual",
        "provider_id": null,
        "outbound_authorized": false
    }));
    let ocr_policy: AnalysisPolicy = roundtrip(json!({
        "task_kind": "ocr",
        "enabled": false,
        "trigger": "manual",
        "provider_id": null,
        "outbound_authorized": false
    }));
    assert_eq!(ocr_policy.task_kind, TaskKind::Ocr);
    let _: AnalysisPolicyListResult = roundtrip(json!({ "policies": [] }));
    let _: GetAnalysisPolicyParams = roundtrip(json!({ "task_kind": "ocr" }));

    let _: AnalysisBatchByClassParams = roundtrip(json!({
        "task_kind": "visual_embedding",
        "asset_class": "frame_sequence",
        "retry_failed": false
    }));
    let _: AnalysisBatchParams = roundtrip(json!({
        "task_kind": "semantic_analysis",
        "asset_ids": ["018f4c2a-0000-7000-8000-000000000001"],
        "retry_failed": false
    }));
    let preview: AnalysisBatchPreviewResult = roundtrip(json!({
        "task_kind": "semantic_analysis",
        "eligible_assets": 3,
        "pending_units": 3,
        "reusable_units": 0,
        "restricted_units": 0,
        "estimated_calls": 3,
        "estimated_cost_cents": 6,
        "excluded": []
    }));
    assert_eq!(preview.estimated_calls, 3);
    let _: AnalysisBatchPreviewResult = roundtrip(json!({
        "task_kind": "semantic_analysis",
        "eligible_assets": 3,
        "pending_units": 0,
        "reusable_units": 0,
        "restricted_units": 3,
        "estimated_calls": 0,
        "estimated_cost_cents": 0,
        "wait_reason": "outbound_not_authorized",
        "excluded": [{ "asset_id": "00000000-0000-0000-0000-000000000000", "reason": "not_found" }]
    }));
    let submit: AnalysisBatchSubmitResult = roundtrip(json!({
        "job_id": "018f4c2a-0000-7000-8000-0000000000bb",
        "task_kind": "semantic_analysis",
        "status": "queued",
        "unit_count": 3,
        "reused_count": 0,
        "estimated_cost_cents": 6
    }));
    assert_eq!(submit.status, JobStatus::Queued);

    let job_result_encoded =
        serde_json::to_value(JobResult::AnalysisBatch(AnalysisBatchJobResult {
            task_kind: TaskKind::VisualEmbedding,
            counts: AnalysisBatchCounts {
                total: 2,
                succeeded: 1,
                failed: 1,
                waiting: 0,
                reused: 0,
            },
            items: vec![AnalysisBatchUnitOutcome {
                asset_id: "018f4c2a-0000-7000-8000-000000000001".to_string(),
                version_id: "018f4c2a-0000-7000-8000-000000000002".to_string(),
                frame_key: Some("f00".to_string()),
                unit_id: Some(5),
                status: "succeeded".to_string(),
                wait_reason: None,
                error: None,
                provider_id: Some("stub".to_string()),
                model: Some("vision-model".to_string()),
            }],
            items_truncated: false,
        }))
        .unwrap();
    let _: JobResult = roundtrip(job_result_encoded);
    let job_result_error: JobResult = roundtrip(json!({
        "analysis_batch": {
            "task_kind": "visual_embedding",
            "counts": { "total": 1, "succeeded": 0, "failed": 1, "waiting": 0, "reused": 0 },
            "items": [{
                "asset_id": "018f4c2a-0000-7000-8000-000000000001",
                "version_id": "018f4c2a-0000-7000-8000-000000000002",
                "status": "failed",
                "error": { "reason": "provider_http_status", "message": "provider returned a non-2xx status", "http_status": 500 }
            }],
            "items_truncated": false
        }
    }));
    assert!(matches!(job_result_error, JobResult::AnalysisBatch(_)));

    let _: AnalysisCoverageParams = roundtrip(json!({ "asset_ids": [] }));
    let coverage: AnalysisCoverageResult = roundtrip(json!({
        "total_active": 4,
        "authoritative_descriptions": { "covered": 1, "total": 4 },
        "authoritative_tags": { "covered": 3, "total": 4 },
        "machine_suggestions": { "assets_with_suggestions": 2, "total": 4 },
        "collection_id": "018f4c2a-0000-7000-8000-0000000000c1",
        "tasks": [{
            "task_kind": "visual_embedding",
            "covered_assets": 1,
            "partial_assets": 1,
            "waiting_assets": 1,
            "failed_assets": 0,
            "pending_assets": 1,
            "waiting": { "waiting_budget": 3 },
            "pending_units": 3,
            "waiting_budget": 3,
            "units_total": 7,
            "units_queued": 3,
            "units_running": 0,
            "units_succeeded": 4,
            "units_failed": 0,
            "units_unknown": 0,
            "units_skipped": 0
        }],
        "visual_partial_sequences": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "version_id": "018f4c2a-0000-7000-8000-000000000002",
            "processed_frames": 4,
            "applicable_frames": 7
        }],
        "ocr_partial_sequences": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "version_id": "018f4c2a-0000-7000-8000-000000000002",
            "processed_frames": 2,
            "applicable_frames": 7
        }],
        "semantic_partial_sequences": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "version_id": "018f4c2a-0000-7000-8000-000000000002",
            "processed_frames": 80,
            "applicable_frames": 128,
            "processed_segments": 2,
            "applicable_segments": 3,
            "frames_seen": ["f00", "f07"],
            "coverage_intervals": [{
                "start_index": 0,
                "end_index": 0,
                "start_frame_key": "f00",
                "end_frame_key": "f00",
                "frame_count": 1
            }]
        }]
    }));
    assert_eq!(coverage.total_active, 4);
    assert_eq!(coverage.authoritative_tags.covered, 3);
    assert_eq!(
        coverage.collection_id.as_deref(),
        Some("018f4c2a-0000-7000-8000-0000000000c1")
    );
    assert_eq!(coverage.ocr_partial_sequences.len(), 1);
    assert_eq!(coverage.semantic_partial_sequences.len(), 1);
    assert_eq!(
        coverage.semantic_partial_sequences[0].coverage_intervals[0].frame_count,
        1
    );
    let retrieval_coverage: RetrievalCoverage = roundtrip(json!({
        "total_active": 4,
        "lexical_indexed": 4,
        "semantic_indexed": 1,
        "semantic_partial": 1,
        "derived_features_indexed": 4,
        "text_vector_indexed": 0,
        "visual_vector_indexed": 0
    }));
    assert_eq!(retrieval_coverage.semantic_partial, 1);

    let _: AnalysisUsageParams = roundtrip(json!({ "day": "2026-12-17" }));
    let usage: AnalysisUsageResult = roundtrip(json!({
        "day": "2026-12-17",
        "timezone": "UTC",
        "daily_budget_cents": 10,
        "spent_cents": 4,
        "reserved_cents": 2,
        "remaining_cents": 4,
        "external_calls": 1,
        "external_spent_cents": 2,
        "local_calls": 1,
        "local_spent_cents": 2,
        "providers": [{
            "provider_id": "stub",
            "model": "vision-model",
            "model_version": "2026-01",
            "external_calls": 1,
            "local_calls": 1,
            "external_spent_cents": 2,
            "local_spent_cents": 2,
            "reserved_cents": 2
        }],
        "entries": [{
            "job_id": "018f4c2a-0000-7000-8000-0000000000bb",
            "task_kind": "visual_embedding",
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "version_id": "018f4c2a-0000-7000-8000-000000000002",
            "frame_key": "f00",
            "provider_id": "stub",
            "model": "vision-model",
            "model_version": "2026-01",
            "cost_cents": 2,
            "status": "succeeded",
            "created_at": "2026-12-17T10:00:00Z",
            "settled_at": "2026-12-17T10:00:01Z",
            "external": true
        }]
    }));
    assert_eq!(usage.entries.len(), 1);
}

#[test]
fn unknown_enum_values_decode_forward_compatibly() {
    assert_eq!(
        serde_json::to_value(HitReasonKind::TextVector).unwrap(),
        json!("text_vector")
    );
    assert_eq!(HitReasonKind::TextVector.as_str(), "text_vector");
    let reason: HitReason = serde_json::from_value(json!({
        "kind": "future_reason",
        "field": "future.field",
        "detail": "from a newer server"
    }))
    .expect("unknown hit reason must decode");
    assert_eq!(reason.kind, HitReasonKind::Unknown);
    assert_eq!(reason.kind.as_str(), "unknown");
    assert_eq!(serde_json::to_value(reason.kind).unwrap(), json!("unknown"));
    assert_eq!(
        serde_json::to_value(HitReasonKind::Similar).unwrap(),
        json!("similar")
    );

    let card: SearchCard = serde_json::from_value(json!({
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "version_id": "018f4c2a-0000-7000-8000-000000000002",
        "asset_class": "frame_sequence",
        "tags": [],
        "facts": {
            "source_width": 64,
            "source_height": 64,
            "frame_structure_mode": "single",
            "slot_count": 1,
            "empty_slot_count": 0,
            "has_alpha_channel": true,
            "transparent_pixel_count": 0,
            "is_fully_opaque": true
        },
        "reasons": [{
            "kind": "future_reason",
            "field": "future.field",
            "detail": "from a newer server"
        }],
        "processing": {
            "previews": "ready",
            "search_index": "ready",
            "derived_paused": false
        }
    }))
    .expect("search card with unknown reason kind must decode");
    assert_eq!(card.reasons[0].kind, HitReasonKind::Unknown);

    let mode: RetrievalMode =
        serde_json::from_value(json!("future_mode")).expect("unknown retrieval mode");
    assert_eq!(mode, RetrievalMode::Unknown);
    assert_eq!(mode.as_str(), "unknown");

    for (kind, text) in [
        (TaskKind::SemanticAnalysis, "semantic_analysis"),
        (TaskKind::TextEmbedding, "text_embedding"),
        (TaskKind::VisualEmbedding, "visual_embedding"),
        (TaskKind::Ocr, "ocr"),
        (TaskKind::QueryEmbedding, "query_embedding"),
        (TaskKind::MultimodalRerank, "multimodal_rerank"),
    ] {
        assert_eq!(serde_json::to_value(kind).unwrap(), json!(text));
        assert_eq!(kind.as_str(), text);
    }
    let unknown_task: TaskKind =
        serde_json::from_value(json!("future_task")).expect("unknown usage task kind");
    assert_eq!(unknown_task, TaskKind::Unknown);
    assert_eq!(unknown_task.as_str(), "unknown");
    assert_eq!(
        serde_json::to_value(unknown_task).unwrap(),
        json!("unknown")
    );

    let usage: AnalysisUsageResult = serde_json::from_value(json!({
        "day": "2026-12-18",
        "timezone": "UTC",
        "daily_budget_cents": 10,
        "spent_cents": 2,
        "reserved_cents": 0,
        "remaining_cents": 8,
        "entries": [{
            "task_kind": "future_task",
            "provider_id": "stub",
            "model": "model",
            "model_version": "1",
            "cost_cents": 2,
            "status": "succeeded",
            "created_at": "2026-12-18T00:00:00Z"
        }]
    }))
    .expect("usage result with unknown task kind must decode");
    assert_eq!(usage.entries.len(), 1);
    assert_eq!(usage.entries[0].task_kind, TaskKind::Unknown);

    // Known JSON contract shapes are unchanged.
    let known: HitReason = serde_json::from_value(json!({
        "kind": "rerank",
        "field": "score",
        "detail": "fused=0.01"
    }))
    .unwrap();
    assert_eq!(known.kind, HitReasonKind::Rerank);
    assert_eq!(
        serde_json::to_value(known).unwrap(),
        json!({ "kind": "rerank", "field": "score", "detail": "fused=0.01" })
    );
}

// ---------------------------------------------------------------------------
// v0.18 metadata write tools. `R22`..`R49` are the contract's JSON examples
// copied verbatim; `contract_result` checks the whole envelope and that the
// typed result re-encodes to the documented JSON.
// ---------------------------------------------------------------------------
