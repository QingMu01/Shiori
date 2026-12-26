use super::support::*;
use super::*;

#[test]
fn contract_update_metadata_examples() {
    let preview: UpdateMetadataResult = contract_result(R24);
    assert!(!preview.atomic);
    assert_eq!(
        preview.items[0].status,
        UpdateMetadataItemStatus::WouldUpdate
    );
    assert!(preview.items[0].skipped_fields.is_empty());

    let fill_missing: UpdateMetadataResult = contract_result(R24B);
    assert_eq!(
        fill_missing.items[0].skipped_fields,
        vec!["summary".to_string()]
    );
    assert_eq!(
        fill_missing.items[0].changed_fields,
        vec!["description".to_string()]
    );

    let stale: UpdateMetadataResult = contract_result(R25);
    assert_eq!(
        stale.items[0].error.as_ref().unwrap().code,
        ErrorCode::StaleRevision
    );

    let protected: UpdateMetadataResult = contract_result(R25B);
    assert_eq!(
        protected.items[0].error.as_ref().unwrap().details["fields"],
        json!(["description"])
    );

    let aborted = contract_error(R25C);
    assert_eq!(aborted.code, ErrorCode::Conflict);
    assert_eq!(aborted.details["reason"], json!("atomic_batch_aborted"));
    let failures = aborted.details["failures"].as_array().expect("failures");
    assert_eq!(failures.len(), 2);
    assert_eq!(failures[0]["item_index"], json!(1));

    let params: UpdateMetadataParams = roundtrip(json!({
        "dry_run": true,
        "atomic": true,
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "expected_metadata_revision": 1,
            "mode": "fill_missing",
            "patch": {
                "title": "灰白向上爆发",
                "tags_add": ["向上爆发"],
                "tags_remove": ["能量"],
                "relations_add": [{ "kind": "variant_of", "asset_id": "018f4c2a-0000-7000-8000-000000000002" }],
                "relations_remove": [{ "kind": "references", "asset_id": "018f4c2a-0000-7000-8000-000000000003" }]
            }
        }]
    }));
    assert_eq!(params.atomic, Some(true));
    assert_eq!(params.items[0].mode, Some(MetadataUpdateMode::FillMissing));
    assert!(params.items[0].patch.unknown.is_empty());
    let relation = &params.items[0].patch.relations_add.as_ref().unwrap()[0];
    assert_eq!(relation.kind, RelationKind::VariantOf);
    assert_eq!(
        serde_json::to_value(MetadataUpdateMode::Merge).unwrap(),
        json!("merge")
    );
    assert_eq!(MetadataUpdateMode::default(), MetadataUpdateMode::Merge);

    // `collections` is not a patch field, so it stays in `unknown` for Core
    // to reject as read-only.
    let read_only: MetadataPatch = roundtrip(json!({
        "collections": ["018f4c2a-0000-7000-8000-0000000000c1"]
    }));
    assert_eq!(read_only.unknown.len(), 1);
    assert!(read_only.relations_add.is_none());
}

#[test]
fn contract_revert_and_review_examples() {
    let reverted: UpdateMetadataResult = contract_result(R42);
    assert!(!reverted.atomic);
    assert_eq!(reverted.items[0].status, UpdateMetadataItemStatus::Updated);
    assert_eq!(reverted.items[0].changed_fields, vec!["tags".to_string()]);

    let params: RevertMetadataParams = roundtrip(json!({
        "dry_run": true,
        "atomic": false,
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "expected_metadata_revision": 4,
            "to_revision": 2,
            "fields": ["tags", "relations"]
        }]
    }));
    assert_eq!(params.items[0].to_revision, 2);
    assert_eq!(params.items[0].fields.as_ref().unwrap().len(), 2);
    let everything: RevertMetadataParams = roundtrip(json!({
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "expected_metadata_revision": 4,
            "to_revision": 1
        }]
    }));
    assert_eq!(everything.items[0].fields, None);

    let reviewed: ReviewMetadataResult = contract_result(R43);
    assert!(!reviewed.atomic);
    assert_eq!(reviewed.items[0].status, ReviewItemStatus::Reviewed);
    assert!(reviewed.items[0].applied);
    assert_eq!(
        reviewed.items[0].fields,
        vec!["description".to_string(), "tags".to_string()]
    );
    assert_eq!(reviewed.items[0].metadata_revision, Some(3));
    let review_params: ReviewMetadataParams = roundtrip(json!({
        "dry_run": true,
        "items": [{
            "asset_id": "018f4c2a-0000-7000-8000-000000000001",
            "expected_metadata_revision": 3,
            "fields": ["description", "tags"]
        }]
    }));
    assert_eq!(review_params.items[0].fields.len(), 2);
    assert_eq!(review_params.atomic, None);
}

#[test]
fn contract_collections_examples() {
    let list_params: CollectionsListParams = roundtrip(json!({
        "collection_ids": ["018f4c2a-0000-7000-8000-0000000000c1"]
    }));
    assert_eq!(list_params.collection_ids.as_ref().unwrap().len(), 1);
    let _: CollectionsListResult = roundtrip(json!({
        "collections": [{
            "collection_id": "018f4c2a-0000-7000-8000-0000000000c1",
            "name": "受击反馈",
            "description": "受击与爆发特效",
            "revision": 2,
            "member_count": 2,
            "created_at": "2026-12-19T10:00:00Z",
            "updated_at": "2026-12-19T10:00:05Z"
        }]
    }));

    let updated: CollectionsUpdateResult = contract_result(R45);
    assert_eq!(updated.operations.len(), 2);
    assert_eq!(
        updated.operations[1].op,
        CollectionOperationKind::AddMembers
    );
    assert_eq!(updated.operations[1].revision, Some(2));
    assert_eq!(updated.operations[1].added.len(), 2);
    assert!(updated.operations[0].error.is_none());

    let conflict: CollectionsUpdateResult = contract_result(R46);
    let failed = &conflict.operations[0];
    assert!(!failed.ok);
    assert_eq!(failed.status, CollectionOperationStatus::Failed);
    assert_eq!(failed.error.as_ref().unwrap().code, ErrorCode::Conflict);

    let params: CollectionsUpdateParams = roundtrip(json!({
        "dry_run": true,
        "atomic": false,
        "operations": [
            { "op": "create", "name": "受击反馈", "description": "受击与爆发特效" },
            { "op": "rename", "collection_id": "018f4c2a-0000-7000-8000-0000000000c1", "expected_revision": 1, "name": "受击" },
            { "op": "delete", "collection_id": "018f4c2a-0000-7000-8000-0000000000c1", "expected_revision": 2 },
            { "op": "add_members", "collection_id": "018f4c2a-0000-7000-8000-0000000000c1", "asset_ids": ["018f4c2a-0000-7000-8000-000000000001", "018f4c2a-0000-7000-8000-000000000002"] },
            { "op": "remove_members", "collection_id": "018f4c2a-0000-7000-8000-0000000000c1", "asset_ids": ["018f4c2a-0000-7000-8000-000000000002"] }
        ]
    }));
    for (kind, text) in [
        (CollectionOperationKind::Create, "create"),
        (CollectionOperationKind::Rename, "rename"),
        (CollectionOperationKind::Delete, "delete"),
        (CollectionOperationKind::AddMembers, "add_members"),
        (CollectionOperationKind::RemoveMembers, "remove_members"),
    ] {
        assert_eq!(serde_json::to_value(kind).unwrap(), json!(text));
    }
    let kinds: Vec<CollectionOperationKind> = params
        .operations
        .iter()
        .map(|operation| operation.kind())
        .collect();
    assert_eq!(
        kinds,
        vec![
            CollectionOperationKind::Create,
            CollectionOperationKind::Rename,
            CollectionOperationKind::Delete,
            CollectionOperationKind::AddMembers,
            CollectionOperationKind::RemoveMembers,
        ]
    );
    assert!(matches!(
        &params.operations[1],
        CollectionOperation::Rename { name, description: None, .. } if name.as_deref() == Some("受击")
    ));
    assert!(matches!(
        &params.operations[4],
        CollectionOperation::RemoveMembers { asset_ids, .. } if asset_ids.len() == 1
    ));

    // Each op accepts only its own keys, and the op tag is a closed set.
    for invalid in [
        json!({ "op": "create", "name": "x", "collection_id": "018f4c2a-0000-7000-8000-0000000000c1" }),
        json!({ "op": "delete", "collection_id": "018f4c2a-0000-7000-8000-0000000000c1", "asset_ids": [] }),
        json!({ "op": "add_members", "collection_id": "018f4c2a-0000-7000-8000-0000000000c1" }),
        json!({ "op": "merge", "collection_id": "018f4c2a-0000-7000-8000-0000000000c1" }),
        json!({ "name": "no op tag" }),
    ] {
        assert!(
            serde_json::from_value::<CollectionOperation>(invalid.clone()).is_err(),
            "{invalid} must be rejected"
        );
    }

    let partial: CollectionsUpdateResult = roundtrip(json!({
        "dry_run": false,
        "atomic": false,
        "status": "partial",
        "success_count": 1,
        "failure_count": 0,
        "operations": [{
            "index": 0,
            "op": "add_members",
            "ok": true,
            "collection_id": "018f4c2a-0000-7000-8000-0000000000c1",
            "revision": 3,
            "status": "partial",
            "added": ["018f4c2a-0000-7000-8000-000000000001"],
            "unchanged": ["018f4c2a-0000-7000-8000-000000000002"],
            "failed": [{
                "asset_id": "018f4c2a-0000-7000-8000-000000000099",
                "error": { "code": "not_found", "message": "resource not found", "retryable": false, "details": {} }
            }]
        }]
    }));
    let operation = &partial.operations[0];
    assert_eq!(operation.status, CollectionOperationStatus::Partial);
    assert_eq!(operation.failed[0].error.code, ErrorCode::NotFound);
}

#[test]
fn contract_field_policy_examples() {
    let notes: FieldPolicy = contract_result(R44);
    assert_eq!(notes.mode, FieldPolicyMode::Restricted);
    assert_eq!(notes.allowed_kinds, vec![FieldSourceKind::Human]);
    let _: FieldPolicyListResult = roundtrip(json!({
        "policies": [
            { "field": "title", "mode": "open", "allowed_kinds": [], "updated_at": "2026-12-19T10:00:00Z" }
        ]
    }));
    let _: GetFieldPolicyParams = roundtrip(json!({ "field": "notes" }));
    let restricted: FieldPolicySetParams = roundtrip(json!({
        "field": "notes",
        "mode": "restricted",
        "allowed_kinds": ["ai", "human"]
    }));
    assert_eq!(restricted.allowed_kinds.as_ref().unwrap().len(), 2);
    let open: FieldPolicySetParams = roundtrip(json!({ "field": "title", "mode": "open" }));
    assert_eq!(open.allowed_kinds, None);
}

#[test]
fn contract_tag_promotion_examples() {
    let policy: TagPromotionPolicy = contract_result(R47);
    assert!(policy.enabled);
    assert_eq!(policy.min_confidence, 0.8);
    let set: TagPromotionSetParams = roundtrip(json!({ "enabled": false }));
    assert_eq!(set.min_confidence, None);
    let list_params: TagPromotionListParams = roundtrip(json!({ "batch_key": "auto" }));
    assert_eq!(list_params.asset_id, None);

    let promotions: TagPromotionListResult = roundtrip(json!({
        "promotions": [
            {
                "promotion_id": 1,
                "batch_key": "auto",
                "asset_id": "018f4c2a-0000-7000-8000-000000000001",
                "version_id": "018f4c2a-0000-7000-8000-000000000002",
                "from_revision": 1,
                "to_revision": 2,
                "tags": ["受击反馈"],
                "provider_id": "stub",
                "model": "vision-model",
                "model_version": "2026-01",
                "created_at": "2026-12-19T10:00:00Z",
                "reverted_at": "2026-12-19T11:00:00Z"
            },
            {
                "promotion_id": 2,
                "batch_key": "018f4c2a-0000-7000-8000-0000000000bb",
                "asset_id": "018f4c2a-0000-7000-8000-000000000001",
                "version_id": "018f4c2a-0000-7000-8000-000000000002",
                "from_revision": 3,
                "to_revision": 4,
                "tags": ["起手"],
                "provider_id": "stub",
                "model": "vision-model",
                "model_version": "2026-01",
                "created_at": "2026-12-19T12:00:00Z"
            }
        ]
    }));
    assert!(promotions.promotions[1].reverted_at.is_none());

    let _: TagPromotionRevertParams = roundtrip(json!({ "batch_key": "auto", "dry_run": true }));
    let reverted: TagPromotionRevertResult = roundtrip(json!({
        "batch_key": "auto",
        "dry_run": false,
        "items": [
            {
                "asset_id": "018f4c2a-0000-7000-8000-000000000001",
                "ok": true,
                "applied": true,
                "status": "reverted",
                "removed_tags": ["受击反馈"],
                "metadata_revision": 5
            },
            {
                "asset_id": "018f4c2a-0000-7000-8000-000000000002",
                "ok": true,
                "applied": false,
                "status": "unchanged",
                "removed_tags": []
            },
            {
                "asset_id": "018f4c2a-0000-7000-8000-000000000003",
                "ok": false,
                "error": { "code": "not_found", "message": "resource not found", "retryable": false, "details": {} },
                "applied": false,
                "status": "failed",
                "removed_tags": []
            }
        ],
        "success_count": 2,
        "failure_count": 1,
        "status": "partial"
    }));
    assert_eq!(
        reverted.items[0].status,
        TagPromotionRevertItemStatus::Reverted
    );
    assert_eq!(
        reverted.items[2].status,
        TagPromotionRevertItemStatus::Failed
    );
    assert_eq!(
        serde_json::to_value(TagPromotionRevertItemStatus::WouldRevert).unwrap(),
        json!("would_revert")
    );
}

#[test]
fn contract_controlled_terms_examples() {
    let set: ControlledTermSetResult = contract_result(R48);
    assert_eq!(set.term.canonical, "受击反馈");
    assert_eq!(
        set.term.aliases,
        vec!["hit feedback".to_string(), "impact feedback".to_string()]
    );
    let _: ControlledTermsListResult = roundtrip(json!({
        "terms": [
            { "canonical": "受击反馈", "aliases": [] },
            { "canonical": "向上爆发", "aliases": ["upward burst"] }
        ]
    }));
    let params: ControlledTermSetParams = roundtrip(json!({
        "canonical": "受击反馈",
        "aliases": ["hit feedback"]
    }));
    assert_eq!(params.aliases.len(), 1);
}

#[test]
fn contract_audit_read_examples() {
    let audit: AuditReadResult = contract_result(R49);
    let event = &audit.events[0];
    assert_eq!(event.principal.as_ref().unwrap().kind, ActorKind::Ai);
    assert_eq!(event.result, AuditOutcome::Ok);
    assert_eq!(event.detail["metadata_revision"], json!(2));

    let params: AuditReadParams = roundtrip(json!({
        "after_seq": 12,
        "limit": 500,
        "asset_id": "018f4c2a-0000-7000-8000-000000000001",
        "session_id": "018f4c2a-0000-7000-8000-0000000000aa",
        "command": "assets.update_metadata",
        "result": "error"
    }));
    assert_eq!(params.result, Some(AuditOutcome::Error));
    assert_eq!(DEFAULT_AUDIT_READ_LIMIT, 100);
    assert_eq!(MAX_AUDIT_READ_LIMIT, 500);

    let failed: AuditReadResult = serde_json::from_value(json!({
        "events": [{
            "seq": 13,
            "at": "2026-12-17T10:05:01Z",
            "principal": { "kind": "system", "id": "system" },
            "command": "metadata.tag_promotion",
            "resource": "asset:018f4c2a-0000-7000-8000-000000000001",
            "result": "future_outcome",
            "error_code": "conflict",
            "detail": { "reason": "atomic_batch_aborted" }
        }],
        "next_seq": 12,
        "has_more": false
    }))
    .expect("unknown audit outcome must decode");
    assert_eq!(failed.events[0].result, AuditOutcome::Unknown);
    assert_eq!(failed.events[0].result.as_str(), "unknown");
    assert_eq!(failed.events[0].error_code, Some(ErrorCode::Conflict));
    assert_eq!(
        failed.events[0].principal.as_ref().unwrap().kind,
        ActorKind::System
    );
}

#[test]
fn contract_jobs_list_examples() {
    let jobs: JobsListResult = contract_result(R41B);
    assert_eq!(jobs.jobs.len(), 1);
    assert!(!jobs.has_more);
    assert!(jobs.next_cursor.is_none());
    assert_eq!(jobs.jobs[0].kind, JobKind::ImportCommit);
    let summary = serde_json::to_value(&jobs.jobs[0]).unwrap();
    assert!(summary.get("result").is_none());
    assert!(summary.get("error").is_none());

    let params: JobsListParams = roundtrip(json!({
        "status": "running",
        "kind": "analysis_batch",
        "limit": 200,
        "cursor": "opaque"
    }));
    assert_eq!(params.status, Some(JobStatus::Running));
    let default: JobsListParams = serde_json::from_value(json!({})).expect("all filters optional");
    assert_eq!(default.kind, None);
    assert_eq!(DEFAULT_JOBS_LIST_LIMIT, 50);
    assert_eq!(MAX_JOBS_LIST_LIMIT, 200);
}
