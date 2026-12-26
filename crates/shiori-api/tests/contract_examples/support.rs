use super::*;

pub(crate) fn roundtrip<T>(example: Value) -> T
where
    T: Serialize + DeserializeOwned,
{
    let parsed: T = serde_json::from_value(example.clone()).expect("example must deserialize");
    let serialized = serde_json::to_value(&parsed).expect("value must serialize");
    assert_eq!(serialized, example, "roundtrip must preserve JSON shape");
    parsed
}

pub(crate) fn contract_result<T>(example: &str) -> T
where
    T: Serialize + DeserializeOwned,
{
    let envelope: Value = serde_json::from_str(example).expect("example must be JSON");
    let response: ApiResponse = roundtrip(envelope);
    let result = response.into_result().expect("example must be a success");
    let parsed: T =
        serde_json::from_value(result.clone()).expect("example result must deserialize");
    assert_eq!(
        serde_json::to_value(&parsed).expect("typed result must serialize"),
        result,
        "typed result must re-encode to the documented JSON"
    );
    parsed
}

pub(crate) fn contract_error(example: &str) -> ApiError {
    let envelope: Value = serde_json::from_str(example).expect("example must be JSON");
    let response: ApiResponse = roundtrip(envelope);
    response
        .into_result()
        .expect_err("example must be a failure")
}

pub(crate) const R22: &str = r#"{"protocol_version":"1","id":"r22","ok":true,"result":{"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":true,"asset":{"asset_id":"018f4c2a-0000-7000-8000-000000000001","asset_class":"frame_sequence","lifecycle":{"status":"active"},"placement":{"path":"/"},"current_version_id":"018f4c2a-0000-7000-8000-000000000002","selected_version_id":"018f4c2a-0000-7000-8000-000000000002","metadata_revision":1,"metadata":{"revision":1,"fields":{"title":"向上爆发","summary":"灰白能量从下向上展开的序列","description":"向上爆发系列，灰白能量从底部向上展开。","tags":["向上爆发","灰白","爆发"]},"field_sources":{"title":{"kind":"import","written_at":"2026-12-17T10:00:00Z","review_status":"accepted"},"summary":{"kind":"import","written_at":"2026-12-17T10:00:00Z","review_status":"accepted"},"description":{"kind":"import","written_at":"2026-12-17T10:00:00Z","review_status":"accepted"},"tags":{"kind":"import","written_at":"2026-12-17T10:00:00Z","review_status":"accepted"}},"history":[{"revision":1,"at":"2026-12-17T10:00:00Z","source":{"kind":"import","written_at":"2026-12-17T10:00:00Z","review_status":"accepted"},"changes":[{"field":"title","before":null,"after":"向上爆发"},{"field":"tags","before":null,"after":["向上爆发","灰白","爆发"]}]}]},"version":{"version_id":"018f4c2a-0000-7000-8000-000000000002","asset_id":"018f4c2a-0000-7000-8000-000000000001","version_number":1,"origin":"import","created_at":"2026-12-17T10:00:00Z","created_by":{"kind":"human","principal_id":"local-admin"},"file_refs":[{"role":"primary","name":"upward_burst.png","mime":"image/png","blob_sha256":"04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d","size_bytes":5347}],"technical_facts":{"mime":"image/png","size_bytes":5347,"sha256":"04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d","source_width":256,"source_height":128,"has_alpha_channel":true,"total_pixel_count":32768,"transparent_pixel_count":30402,"is_fully_opaque":false},"frame_map":{"mode":"grid","grid":{"columns":4,"rows":2,"origin":[0,0],"cell":[64,64],"gap":[0,0],"order":"row_major"},"frames":[{"key":"f00","index":0,"source_file":"primary","rect":{"x":0,"y":0,"width":64,"height":64},"empty":false},{"key":"f04","index":4,"source_file":"primary","rect":{"x":0,"y":64,"width":64,"height":64},"empty":false},{"key":"f07","index":7,"source_file":"primary","rect":{"x":192,"y":64,"width":64,"height":64},"empty":true}]},"sequences":[{"name":"default","frames":["f00","f01","f02","f03","f04","f05","f06"],"fps":12.0,"loop":false}],"default_sequence":"default","frame_structure_summary":{"mode":"grid","slot_count":8,"empty_slot_count":1,"cell_width":64,"cell_height":64,"playback_frame_count":7,"fps":12.0,"loop":false,"default_sequence":"default"}},"created_at":"2026-12-17T10:00:00Z","updated_at":"2026-12-17T10:00:00Z"}}],"success_count":1,"failure_count":0,"status":"succeeded"}}"#;

pub(crate) const R23: &str = r#"{"protocol_version":"1","id":"r23","ok":true,"result":{"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000099","ok":false,"error":{"code":"not_found","message":"resource not found","retryable":false,"details":{}}}],"success_count":0,"failure_count":1,"status":"failed"}}"#;

pub(crate) const R24: &str = r#"{"protocol_version":"1","id":"r24","ok":true,"result":{"dry_run":true,"atomic":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":true,"applied":false,"status":"would_update","changed_fields":["title"],"metadata_revision":1}],"success_count":1,"failure_count":0,"status":"succeeded"}}"#;

pub(crate) const R24B: &str = r#"{"protocol_version":"1","id":"r24b","ok":true,"result":{"dry_run":true,"atomic":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":true,"applied":false,"status":"would_update","changed_fields":["description"],"skipped_fields":["summary"],"metadata_revision":1}],"success_count":1,"failure_count":0,"status":"succeeded"}}"#;

pub(crate) const R25: &str = r#"{"protocol_version":"1","id":"r25","ok":true,"result":{"dry_run":false,"atomic":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":false,"error":{"code":"stale_revision","message":"metadata revision changed","retryable":false,"details":{"current":{"metadata_revision":3,"metadata":{"revision":3,"fields":{"title":"人工标题"}}}}},"applied":false,"status":"failed","changed_fields":[]}],"success_count":0,"failure_count":1,"status":"failed"}}"#;

pub(crate) const R25B: &str = r#"{"protocol_version":"1","id":"r25b","ok":true,"result":{"dry_run":false,"atomic":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":false,"error":{"code":"conflict","message":"field value written by a human cannot be overwritten by an AI session","retryable":false,"details":{"reason":"human_value_protected","fields":["description"]}},"applied":false,"status":"failed","changed_fields":[]}],"success_count":0,"failure_count":1,"status":"failed"}}"#;

pub(crate) const R25C: &str = r#"{"protocol_version":"1","id":"r25c","ok":false,"error":{"code":"conflict","message":"atomic batch aborted","retryable":false,"details":{"reason":"atomic_batch_aborted","failures":[{"item_index":1,"asset_id":"018f4c2a-0000-7000-8000-000000000002","error":{"code":"out_of_scope","message":"field is restricted by policy","retryable":false,"details":{"field":"notes","reason":"field_restricted","allowed_kinds":["human"]}}},{"item_index":2,"asset_id":"018f4c2a-0000-7000-8000-000000000003","error":{"code":"stale_revision","message":"metadata revision changed","retryable":false,"details":{"current":{"metadata_revision":4,"metadata":{"revision":4,"fields":{}}}}}}]}}}"#;

pub(crate) const R41B: &str = r#"{"protocol_version":"1","id":"r41b","ok":true,"result":{"jobs":[{"job_id":"018f4c2a-0000-7000-8000-0000000000bb","kind":"import_commit","status":"partial","created_at":"2026-12-17T10:01:00Z","started_at":"2026-12-17T10:01:01Z","finished_at":"2026-12-17T10:01:02Z","attempts":1,"progress":{"completed":2,"total":2},"owner":{"kind":"admin"},"library_visible":true}],"has_more":false}}"#;

pub(crate) const R42: &str = r#"{"protocol_version":"1","id":"r42","ok":true,"result":{"dry_run":false,"atomic":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":true,"applied":true,"status":"updated","changed_fields":["tags"],"metadata_revision":4}],"success_count":1,"failure_count":0,"status":"succeeded"}}"#;

pub(crate) const R43: &str = r#"{"protocol_version":"1","id":"r43","ok":true,"result":{"dry_run":false,"atomic":false,"items":[{"asset_id":"018f4c2a-0000-7000-8000-000000000001","ok":true,"applied":true,"status":"reviewed","fields":["description","tags"],"metadata_revision":3}],"success_count":1,"failure_count":0,"status":"succeeded"}}"#;

pub(crate) const R44: &str = r#"{"protocol_version":"1","id":"r44","ok":true,"result":{"field":"notes","mode":"restricted","allowed_kinds":["human"],"updated_at":"2026-12-19T10:00:00Z"}}"#;

pub(crate) const R45: &str = r#"{"protocol_version":"1","id":"r45","ok":true,"result":{"dry_run":false,"atomic":false,"status":"succeeded","success_count":2,"failure_count":0,"operations":[{"index":0,"op":"create","ok":true,"collection_id":"018f4c2a-0000-7000-8000-0000000000c1","revision":1,"status":"applied"},{"index":1,"op":"add_members","ok":true,"collection_id":"018f4c2a-0000-7000-8000-0000000000c1","revision":2,"status":"applied","added":["018f4c2a-0000-7000-8000-000000000001","018f4c2a-0000-7000-8000-000000000002"]}]}}"#;

pub(crate) const R46: &str = r#"{"protocol_version":"1","id":"r46","ok":true,"result":{"dry_run":false,"atomic":false,"status":"failed","success_count":0,"failure_count":1,"operations":[{"index":0,"op":"create","ok":false,"status":"failed","error":{"code":"conflict","message":"collection name already exists","retryable":false,"details":{"reason":"collection_name_exists","current":{"collection_id":"018f4c2a-0000-7000-8000-0000000000c1","revision":1,"name":"特效"}}}}]}}"#;

pub(crate) const R47: &str = r#"{"protocol_version":"1","id":"r47","ok":true,"result":{"enabled":true,"min_confidence":0.8,"updated_at":"2026-12-19T10:00:00Z"}}"#;

pub(crate) const R48: &str = r#"{"protocol_version":"1","id":"r48","ok":true,"result":{"term":{"canonical":"受击反馈","aliases":["hit feedback","impact feedback"]}}}"#;

pub(crate) const R49: &str = r#"{"protocol_version":"1","id":"r49","ok":true,"result":{"events":[{"seq":12,"at":"2026-12-17T10:05:00Z","principal":{"kind":"ai","id":"agent-claude"},"session_id":"018f4c2a-0000-7000-8000-0000000000aa","adapter":"mcp","request_id":"req-7","command":"assets.update_metadata","resource":"asset:018f4c2a-0000-7000-8000-000000000001","result":"ok","detail":{"previous_metadata_revision":1,"metadata_revision":2,"changed_fields":["description"]}}],"next_seq":12,"has_more":false}}"#;
