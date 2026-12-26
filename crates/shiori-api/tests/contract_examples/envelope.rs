use super::support::*;
use super::*;

#[test]
fn envelope_examples_roundtrip() {
    let request = json!({
        "protocol_version": "1",
        "id": "req-001",
        "method": "assets.update_metadata",
        "params": {
            "dry_run": true,
            "items": [{
                "asset_id": "018f4c2a-0000-7000-8000-000000000001",
                "expected_metadata_revision": 1,
                "patch": { "title": "灰白向上爆发" }
            }]
        },
        "token": "shiori_018f4c2a-0000-7000-8000-0000000000aa_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "idempotency_key": "label-a-001"
    });
    let parsed: ApiRequest = roundtrip(request);
    assert_eq!(parsed.method, "assets.update_metadata");
    assert_eq!(parsed.idempotency_key.as_deref(), Some("label-a-001"));

    let success = json!({
        "protocol_version": "1",
        "id": "req-002",
        "ok": true,
        "result": { "shutting_down": true }
    });
    let parsed: ApiResponse = roundtrip(success);
    assert_eq!(
        parsed.into_result().unwrap(),
        json!({"shutting_down": true})
    );

    let failure = json!({
        "protocol_version": "1",
        "id": "req-003",
        "ok": false,
        "error": {
            "code": "invalid_request",
            "message": "unknown field `sha256` in metadata patch",
            "retryable": false,
            "details": {
                "field": "sha256",
                "reason": "field_not_writable"
            }
        }
    });
    let parsed: ApiResponse = roundtrip(failure);
    let error = parsed.into_result().unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert!(!error.retryable);

    let malformed = json!({
        "protocol_version": "1",
        "id": null,
        "ok": false,
        "error": {
            "code": "invalid_request",
            "message": "request is not valid JSON",
            "retryable": false,
            "details": {}
        }
    });
    let parsed: ApiResponse = roundtrip(malformed);
    assert_eq!(parsed.id, None);
}

#[test]
fn error_codes_and_retryability() {
    let cases = [
        (ErrorCode::InvalidRequest, "invalid_request", false),
        (ErrorCode::Unauthenticated, "unauthenticated", false),
        (ErrorCode::CapabilityRequired, "capability_required", false),
        (ErrorCode::OutOfScope, "out_of_scope", false),
        (ErrorCode::NotFound, "not_found", false),
        (ErrorCode::StaleRevision, "stale_revision", false),
        (ErrorCode::StaleVersion, "stale_version", false),
        (ErrorCode::Conflict, "conflict", false),
        (ErrorCode::UnsupportedType, "unsupported_type", false),
        (ErrorCode::RateLimited, "rate_limited", true),
        (ErrorCode::JobFailed, "job_failed", false),
        (ErrorCode::Internal, "internal", false),
    ];
    for (code, text, retryable) in cases {
        let value = serde_json::to_value(code).unwrap();
        assert_eq!(value, json!(text));
        assert_eq!(code.retryable(), retryable);
        let error = ApiError::new(code, "message");
        assert_eq!(error.retryable, retryable);
    }
    let denied = json!({
        "code": "rate_limited",
        "message": "session quota exceeded",
        "retryable": true,
        "details": { "retry_after_ms": 1000 }
    });
    let parsed: ApiError = roundtrip(denied);
    assert_eq!(parsed.code, ErrorCode::RateLimited);
    assert!(parsed.retryable);
}

#[test]
fn request_validation_rejects_unknown_fields() {
    let bad_envelope = json!({
        "protocol_version": "1",
        "id": "req-004",
        "method": "server.info",
        "params": {},
        "token": "x",
        "extra": true
    });
    assert!(serde_json::from_value::<ApiRequest>(bad_envelope).is_err());

    let bad_filter = json!({
        "filters": { "transparency": true }
    });
    assert!(serde_json::from_value::<SearchParams>(bad_filter).is_err());
}
