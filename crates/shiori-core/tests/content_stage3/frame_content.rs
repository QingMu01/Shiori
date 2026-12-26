use super::support::*;
use super::*;

#[test]
fn replace_content_upload_and_reuse_frame_structure() {
    let mut workspace = make_workspace();
    let mut admin = workspace.start_core();
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let session = issue_session(&mut admin, "replacer", CapabilityTier::FullContentWrite);
    let mut data =
        ApiClient::connect_data(&workspace.runtime, &session.token).expect("connect data");

    // Import sample A as a grid frame sequence.
    let plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id.clone()),
                None,
                vec![manifest_item(
                    SampleCode::A.relative_path(),
                    None,
                    samples::sample_frame_structure(SampleCode::A),
                )],
                None,
            ),
            None,
        )
        .expect("plan A");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit A");
    let job = wait_job(&mut admin, &commit.job_id);
    let result = match job.result.unwrap() {
        JobResult::ImportCommit(result) => result,
        other => panic!("{other:?}"),
    };
    let asset_id = result.items[0].asset_id.clone().unwrap();
    let v1 = result.items[0].version_id.clone().unwrap();
    let asset_v1 = get_asset(&mut admin, &asset_id);

    // Upload a replacement image (same dimensions as sample A) and test dry_run
    // without consuming the upload.
    let upload = admin
        .admin_upload_session_create(
            &CreateUploadSessionParams {
                session_id: Some(session.session.session_id.clone()),
                target_placement: None,
                ttl_seconds: None,
            },
            None,
        )
        .expect("create upload");
    let replacement_png = encode_png(256, 128, &samples::atlas_rgba());
    upload_chunked(
        &mut admin,
        &upload.upload_id,
        "replacement.png",
        &replacement_png,
    );
    admin
        .admin_upload_session_seal(
            &UploadSealParams {
                upload_id: upload.upload_id.clone(),
            },
            None,
        )
        .expect("seal");

    let dry = data
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset_id.clone(),
                expected_version: v1.clone(),
                root_id: None,
                upload_id: Some(upload.upload_id.clone()),
                source: "replacement.png".to_string(),
                files: None,
                frame_structure: None,
                reuse_frame_structure: Some(true),
                dry_run: Some(true),
            },
            None,
        )
        .expect("replace dry run");
    assert!(dry.dry_run);
    assert!(!dry.applied);
    assert_eq!(dry.current_version_id, v1);
    let plan_version = dry.plan.as_ref().unwrap();
    assert_eq!(plan_version.asset_class, AssetClass::FrameSequence);
    assert_eq!(plan_version.frame_map.mode, FrameStructureMode::Grid);
    assert_eq!(plan_version.sequences.len(), 1);
    assert_eq!(plan_version.frame_structure_summary.slot_count, 8);
    // Dry run does not consume the upload.
    let listed = admin
        .admin_upload_session_list(&ListUploadSessionsParams::default())
        .expect("list");
    assert_eq!(
        listed
            .sessions
            .iter()
            .find(|session| session.upload_id == upload.upload_id)
            .unwrap()
            .status,
        UploadSessionStatus::Sealed
    );

    // Conflicting options are rejected.
    let conflict = expect_api_error(data.assets_replace_content(
        &ReplaceContentParams {
            asset_id: asset_id.clone(),
            expected_version: v1.clone(),
            root_id: None,
            upload_id: Some(upload.upload_id.clone()),
            source: "replacement.png".to_string(),
            files: None,
            frame_structure: Some(single_spec()),
            reuse_frame_structure: Some(true),
            dry_run: Some(true),
        },
        None,
    ));
    assert_eq!(conflict.code, ErrorCode::InvalidRequest);
    assert_eq!(
        conflict.details.get("reason").and_then(Value::as_str),
        Some("conflicting_frame_structure_options")
    );

    // Formal replace with upload: creates a new version with the same blob and
    // consumes the upload.
    let replaced = data
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset_id.clone(),
                expected_version: v1.clone(),
                root_id: None,
                upload_id: Some(upload.upload_id.clone()),
                source: "replacement.png".to_string(),
                files: None,
                frame_structure: None,
                reuse_frame_structure: Some(true),
                dry_run: None,
            },
            Some("replace-upload-1"),
        )
        .expect("replace formal");
    assert!(replaced.applied);
    assert_eq!(replaced.previous_version_id, v1);
    let v2 = replaced.current_version_id.clone();
    assert_ne!(v2, v1);
    let version = replaced.version.as_ref().unwrap();
    assert_eq!(version.origin, VersionOrigin::ReplaceContent);
    assert_eq!(version.version_number, 2);
    assert_eq!(
        version.file_refs[0].blob_sha256,
        asset_v1.version.file_refs[0].blob_sha256
    );
    assert_eq!(version.frame_map, asset_v1.version.frame_map);
    assert_eq!(version.sequences, asset_v1.version.sequences);
    // Audit detail records reused_frame_structure.
    wait_until("replace audit", || {
        let events = admin
            .admin_audit_read(&AuditReadParams {
                asset_id: Some(asset_id.clone()),
                command: Some("assets.replace_content".to_string()),
                limit: Some(100),
                ..AuditReadParams::default()
            })
            .expect("audit");
        events
            .events
            .iter()
            .any(|event| event.detail.get("reused_frame_structure") == Some(&json!(true)))
    });
    let upload_status: String = {
        let db = open_db(&workspace.library);
        db.query_row(
            "SELECT status FROM upload_sessions WHERE upload_id = ?1",
            rusqlite::params![upload.upload_id],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert_eq!(upload_status, "consumed");

    // Incompatible reuse (smaller replacement) returns the frame error and
    // does not change the asset.
    let small_png = encode_png(64, 64, &samples::static_rgba());
    let upload2 = admin
        .admin_upload_session_create(
            &CreateUploadSessionParams {
                session_id: Some(session.session.session_id.clone()),
                target_placement: None,
                ttl_seconds: None,
            },
            None,
        )
        .expect("create upload2");
    upload_chunked(&mut admin, &upload2.upload_id, "small.png", &small_png);
    admin
        .admin_upload_session_seal(
            &UploadSealParams {
                upload_id: upload2.upload_id.clone(),
            },
            None,
        )
        .expect("seal2");
    let incompatible = expect_api_error(data.assets_replace_content(
        &ReplaceContentParams {
            asset_id: asset_id.clone(),
            expected_version: v2.clone(),
            root_id: None,
            upload_id: Some(upload2.upload_id.clone()),
            source: "small.png".to_string(),
            files: None,
            frame_structure: None,
            reuse_frame_structure: Some(true),
            dry_run: Some(true),
        },
        None,
    ));
    assert_eq!(incompatible.code, ErrorCode::InvalidRequest);
    assert_eq!(
        incompatible.details.get("reason").and_then(Value::as_str),
        Some("grid_out_of_bounds")
    );
    assert!(incompatible.details.contains_key("source_file_ordinal"));
    assert!(incompatible.details.contains_key("slot_index"));
    assert!(incompatible.details.contains_key("frame_key"));
    // Dry run failure did not consume upload2.
    let upload2_info = admin
        .admin_upload_session_list(&ListUploadSessionsParams::default())
        .expect("list2");
    assert_eq!(
        upload2_info
            .sessions
            .iter()
            .find(|session| session.upload_id == upload2.upload_id)
            .unwrap()
            .status,
        UploadSessionStatus::Sealed
    );

    // Stale expected_version is rejected.
    let stale = expect_api_error(data.assets_replace_content(
        &ReplaceContentParams {
            asset_id: asset_id.clone(),
            expected_version: v1,
            root_id: Some(root_id.clone()),
            upload_id: None,
            source: SampleCode::A.relative_path().to_string(),
            files: None,
            frame_structure: Some(single_spec()),
            reuse_frame_structure: None,
            dry_run: Some(true),
        },
        None,
    ));
    assert_eq!(stale.code, ErrorCode::StaleVersion);

    // Old version previews remain readable after the replace.
    let old_preview = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: Some(asset_v1.version.version_id.clone()),
            kind: PreviewKind::SlotOverlay,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("old overlay preview");
    let read_old = admin
        .previews_read(&PreviewReadParams {
            preview_id: old_preview.preview_id,
            max_size: None,
        })
        .expect("read old preview");
    assert_eq!(read_old.preview.version_id, asset_v1.version.version_id);

    // Current search returns only the new current version.
    let card = admin
        .assets_search(&SearchParams {
            query: Some("阶段3测试".to_string()),
            ..SearchParams::default()
        })
        .expect("search");
    let card = card
        .items
        .iter()
        .find(|card| card.asset_id == asset_id)
        .expect("asset in search");
    assert_eq!(card.version_id, v2);

    workspace.stop_core();
}

// ---------------------------------------------------------------------------
// set_frame_structure / two-session acceptance
// ---------------------------------------------------------------------------

struct FrameStructureAsset {
    asset_id: String,
    v1: String,
    blob_sha: String,
}

fn setup_frame_structure_asset(
    admin: &mut ApiClient,
    runtime: &Path,
    root_id: &str,
) -> (FrameStructureAsset, ApiClient, ApiClient) {
    let session1 = issue_session(admin, "session-one", CapabilityTier::FullContentWrite);
    let session2 = issue_session(admin, "session-two", CapabilityTier::FullContentWrite);
    let s1 = ApiClient::connect_data(runtime, &session1.token).expect("s1");
    let s2 = ApiClient::connect_data(runtime, &session2.token).expect("s2");

    let plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id.to_string()),
                None,
                vec![manifest_item(
                    SampleCode::A.relative_path(),
                    None,
                    samples::sample_frame_structure(SampleCode::A),
                )],
                None,
            ),
            None,
        )
        .expect("plan");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit");
    let job = wait_job(admin, &commit.job_id);
    let result = match job.result.unwrap() {
        JobResult::ImportCommit(result) => result,
        other => panic!("{other:?}"),
    };
    let asset_id = result.items[0].asset_id.clone().unwrap();
    let v1 = result.items[0].version_id.clone().unwrap();
    let initial = get_asset(admin, &asset_id);
    let blob_sha = initial.version.file_refs[0].blob_sha256.clone();
    (
        FrameStructureAsset {
            asset_id,
            v1,
            blob_sha,
        },
        s1,
        s2,
    )
}

fn frame_structure_dry_run_and_validation(
    admin: &mut ApiClient,
    s1: &mut ApiClient,
    asset: &FrameStructureAsset,
) {
    let asset_id = asset.asset_id.clone();
    let v1 = asset.v1.clone();
    // Dry-run FPS-only change produces a diff and plan without changing state.
    let dry = s1
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: asset_id.clone(),
                expected_version: v1.clone(),
                frame_structure: fps_spec(24.0),
                dry_run: Some(true),
            },
            None,
        )
        .expect("dry set");
    assert!(!dry.applied);
    assert!(dry.changed);
    assert_eq!(dry.status, SetFrameStructureStatus::WouldUpdate);
    assert_eq!(dry.current_version_id, v1);
    assert_eq!(dry.previous_version_id, v1);
    assert!(dry.version.is_none());
    assert!(dry.plan.is_some());
    assert!(!dry.diff.mode_changed);
    assert!(!dry.diff.grid_changed);
    assert_eq!(dry.diff.sequences_changed.len(), 1);
    assert_eq!(dry.diff.sequences_changed[0].name, "default");
    assert_eq!(dry.diff.sequences_changed[0].fields, vec!["fps"]);
    assert_eq!(get_asset(admin, &asset_id).current_version_id, v1);

    // Unchanged dry run reports would_unchanged.
    let unchanged_dry = s1
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: asset_id.clone(),
                expected_version: v1.clone(),
                frame_structure: samples::sample_frame_structure(SampleCode::A),
                dry_run: Some(true),
            },
            None,
        )
        .expect("unchanged dry");
    assert!(!unchanged_dry.changed);
    assert_eq!(
        unchanged_dry.status,
        SetFrameStructureStatus::WouldUnchanged
    );
    assert!(!unchanged_dry.diff.changed);

    // Invalid structure is rejected with frame error details.
    let mut bad = samples::sample_frame_structure(SampleCode::A);
    bad.grid.as_mut().unwrap().cell = [100, 100];
    let invalid = expect_api_error(s1.assets_set_frame_structure(
        &SetFrameStructureParams {
            asset_id: asset_id.clone(),
            expected_version: v1.clone(),
            frame_structure: bad,
            dry_run: Some(true),
        },
        None,
    ));
    assert_eq!(invalid.code, ErrorCode::InvalidRequest);
    assert_eq!(
        invalid.details.get("reason").and_then(Value::as_str),
        Some("grid_out_of_bounds")
    );
}

fn frame_structure_formal_update_and_conflict(
    admin: &mut ApiClient,
    s1: &mut ApiClient,
    s2: &mut ApiClient,
    asset: &FrameStructureAsset,
) -> String {
    let asset_id = asset.asset_id.clone();
    let v1 = asset.v1.clone();
    let blob_sha = asset.blob_sha.clone();
    // Formal FPS-only change creates a structure_update version with same blob.
    let updated = s2
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: asset_id.clone(),
                expected_version: v1.clone(),
                frame_structure: fps_spec(24.0),
                dry_run: None,
            },
            Some("set-structure-1"),
        )
        .expect("formal set");
    assert!(updated.applied);
    assert_eq!(updated.status, SetFrameStructureStatus::Updated);
    assert_eq!(updated.previous_version_id, v1);
    let v2 = updated.current_version_id.clone();
    assert_ne!(v2, v1);
    assert_eq!(updated.new_version_id.as_deref(), Some(v2.as_str()));
    let version = updated.version.as_ref().unwrap();
    assert_eq!(version.origin, VersionOrigin::StructureUpdate);
    assert_eq!(version.version_number, 2);
    assert_eq!(version.file_refs[0].blob_sha256, blob_sha);
    assert_eq!(version.sequences[0].fps, Some(24.0));
    assert_eq!(version.frame_map.mode, FrameStructureMode::Grid);
    // Audit detail carries diff info.
    let audit = admin
        .admin_audit_read(&AuditReadParams {
            asset_id: Some(asset_id.clone()),
            command: Some("assets.set_frame_structure".to_string()),
            limit: Some(10),
            ..AuditReadParams::default()
        })
        .expect("audit");
    assert_eq!(audit.events.len(), 1);
    assert_eq!(audit.events[0].detail["diff_changed"], json!(true));

    // Unchanged formal call creates no new version and no new audit.
    let unchanged = s2
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: asset_id.clone(),
                expected_version: v2.clone(),
                frame_structure: fps_spec(24.0),
                dry_run: None,
            },
            Some("set-structure-2"),
        )
        .expect("unchanged set");
    assert_eq!(unchanged.status, SetFrameStructureStatus::Unchanged);
    assert!(!unchanged.applied);
    assert!(!unchanged.changed);
    assert_eq!(get_asset(admin, &asset_id).current_version_id, v2);
    let audit = admin
        .admin_audit_read(&AuditReadParams {
            asset_id: Some(asset_id.clone()),
            command: Some("assets.set_frame_structure".to_string()),
            limit: Some(10),
            ..AuditReadParams::default()
        })
        .expect("audit");
    assert_eq!(audit.events.len(), 1);

    // Two-session acceptance: session1 still holds v1; writing with stale
    // expected_version conflicts and reports the new current version.
    let stale = expect_api_error(s1.assets_set_frame_structure(
        &SetFrameStructureParams {
            asset_id: asset_id.clone(),
            expected_version: v1.clone(),
            frame_structure: fps_spec(30.0),
            dry_run: Some(true),
        },
        None,
    ));
    assert_eq!(stale.code, ErrorCode::StaleVersion);
    assert_eq!(
        stale.details["current"]["current_version_id"].as_str(),
        Some(v2.as_str())
    );
    v2
}

fn frame_structure_restore_and_history(
    admin: &mut ApiClient,
    s1: &mut ApiClient,
    asset: &FrameStructureAsset,
    v1: &str,
    v2: &str,
) -> String {
    let asset_id = asset.asset_id.clone();
    let blob_sha = asset.blob_sha.clone();
    let v1 = v1.to_string();
    let v2 = v2.to_string();
    // Old version previews and content remain reproducible.
    let old_preview = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: Some(v1.clone()),
            kind: PreviewKind::SlotOverlay,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("old preview");
    assert_eq!(old_preview.version_id, v1);
    assert_eq!(old_preview.frames.len(), 8);
    let old_content = admin
        .content_read(&ContentReadParams {
            asset_id: asset_id.clone(),
            version_id: Some(v1.clone()),
            file_role: None,
            ordinal: None,
            offset: None,
            max_bytes: Some(16),
        })
        .expect("old content");
    assert_eq!(old_content.version_id, v1);
    assert_eq!(old_content.sha256, blob_sha);

    // Restore_version back to v1 creates a new restore version; history stays.
    let restore_dry = s1
        .assets_restore_version(
            &RestoreVersionParams {
                asset_id: asset_id.clone(),
                expected_version: v2.clone(),
                version_id: v1.clone(),
                dry_run: Some(true),
            },
            None,
        )
        .expect("restore dry");
    assert!(restore_dry.changed);
    assert_eq!(restore_dry.status, RestoreVersionStatus::WouldRestore);
    assert_eq!(restore_dry.restored_from_version_id, v1);
    let restore_plan = restore_dry.plan.as_ref().unwrap();
    assert_eq!(restore_plan.sequences[0].fps, Some(12.0));
    let restored = s1
        .assets_restore_version(
            &RestoreVersionParams {
                asset_id: asset_id.clone(),
                expected_version: v2.clone(),
                version_id: v1.clone(),
                dry_run: None,
            },
            Some("restore-v1"),
        )
        .expect("restore formal");
    assert!(restored.applied);
    assert_eq!(restored.status, RestoreVersionStatus::Restored);
    let v3 = restored.current_version_id.clone();
    assert_ne!(v3, v1);
    assert_ne!(v3, v2);
    let restored_version = restored.version.as_ref().unwrap();
    assert_eq!(restored_version.origin, VersionOrigin::Restore);
    assert_eq!(restored_version.version_number, 3);
    assert_eq!(restored_version.sequences[0].fps, Some(12.0));
    assert_eq!(restored_version.file_refs[0].blob_sha256, blob_sha);
    // Restoring the current version is unchanged.
    let restore_same = s1
        .assets_restore_version(
            &RestoreVersionParams {
                asset_id: asset_id.clone(),
                expected_version: v3.clone(),
                version_id: v3.clone(),
                dry_run: None,
            },
            None,
        )
        .expect("restore same");
    assert_eq!(restore_same.status, RestoreVersionStatus::Unchanged);
    assert!(!restore_same.changed);
    assert_eq!(get_asset(admin, &asset_id).current_version_id, v3);
    // v2 remains readable.
    let v2_content = admin
        .content_read(&ContentReadParams {
            asset_id: asset_id.clone(),
            version_id: Some(v2.clone()),
            file_role: None,
            ordinal: None,
            offset: Some(8),
            max_bytes: Some(8),
        })
        .expect("v2 content");
    assert_eq!(v2_content.version_id, v2);

    v3
}

fn frame_structure_tag_invalidation(
    library: &Path,
    admin: &mut ApiClient,
    s1: &mut ApiClient,
    asset: &FrameStructureAsset,
    v1: &str,
    v3: &str,
) {
    let asset_id = asset.asset_id.clone();
    let v1 = v1.to_string();
    let v3 = v3.to_string();
    // Tag promotion invalidation on structure update: seed a promoted tag on
    // the current version, then change structure.
    let current = get_asset(admin, &asset_id);
    {
        let db = open_db(library);
        let mut tags = current.metadata.fields.tags.clone();
        tags.push("自动晋升".to_string());
        let tags_json = serde_json::to_string(&tags).unwrap();
        db.execute(
            "UPDATE assets SET tags_json = ?1 WHERE asset_id = ?2",
            rusqlite::params![tags_json, asset_id],
        )
        .unwrap();
        let source_json = json!({
            "kind": "system",
            "written_at": "2026-12-19T00:00:00Z",
            "based_on_version_id": v3,
            "review_status": "unreviewed",
            "policy": "tag_promotion",
            "promotion_batch": "auto"
        })
        .to_string();
        db.execute(
            "INSERT INTO metadata_field_sources(asset_id, field, source_json)
             VALUES (?1, 'tags', ?2)
             ON CONFLICT(asset_id, field) DO UPDATE SET source_json = excluded.source_json",
            rusqlite::params![asset_id, source_json],
        )
        .unwrap();
        db.execute(
            "INSERT INTO tag_promotions(
                batch_key, asset_id, version_id, from_revision, to_revision, tags_json,
                source_json, created_at
             ) VALUES ('auto', ?1, ?2, 1, 2, '[\"自动晋升\"]', '{}', '2026-12-19T00:00:00Z')",
            rusqlite::params![asset_id, v3],
        )
        .unwrap();
    }
    let before_revision = get_asset(admin, &asset_id).metadata_revision;
    let real_change = s1
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: asset_id.clone(),
                expected_version: v3.clone(),
                frame_structure: fps_spec(15.0),
                dry_run: None,
            },
            Some("set-structure-4"),
        )
        .expect("real set");
    assert!(real_change.changed);
    let invalidated_asset = get_asset(admin, &asset_id);
    assert!(
        !invalidated_asset
            .metadata
            .fields
            .tags
            .contains(&"自动晋升".to_string())
    );
    assert_eq!(invalidated_asset.metadata_revision, before_revision + 1);

    // Restore_version also invalidates tags promoted for the replaced version.
    let current_version = invalidated_asset.current_version_id.clone();
    {
        let db = open_db(library);
        let mut tags = invalidated_asset.metadata.fields.tags.clone();
        tags.push("恢复失效".to_string());
        let tags_json = serde_json::to_string(&tags).unwrap();
        db.execute(
            "UPDATE assets SET tags_json = ?1 WHERE asset_id = ?2",
            rusqlite::params![tags_json, asset_id],
        )
        .unwrap();
        let source_json = json!({
            "kind": "system",
            "written_at": "2026-12-19T00:00:00Z",
            "based_on_version_id": current_version,
            "review_status": "unreviewed",
            "policy": "tag_promotion",
            "promotion_batch": "auto"
        })
        .to_string();
        db.execute(
            "INSERT INTO metadata_field_sources(asset_id, field, source_json)
             VALUES (?1, 'tags', ?2)
             ON CONFLICT(asset_id, field) DO UPDATE SET source_json = excluded.source_json",
            rusqlite::params![asset_id, source_json],
        )
        .unwrap();
        db.execute(
            "INSERT INTO tag_promotions(
                batch_key, asset_id, version_id, from_revision, to_revision, tags_json,
                source_json, created_at
             ) VALUES ('auto', ?1, ?2, 1, 2, '[\"恢复失效\"]', '{}', '2026-12-19T00:00:00Z')",
            rusqlite::params![asset_id, current_version],
        )
        .unwrap();
    }
    let before_restore_revision = get_asset(admin, &asset_id).metadata_revision;
    let restore_after_seed = admin
        .assets_restore_version(
            &RestoreVersionParams {
                asset_id: asset_id.clone(),
                expected_version: current_version.clone(),
                version_id: v1.clone(),
                dry_run: None,
            },
            None,
        )
        .expect("restore invalidating");
    assert!(restore_after_seed.applied);
    let after_restore_asset = get_asset(admin, &asset_id);
    assert!(
        !after_restore_asset
            .metadata
            .fields
            .tags
            .contains(&"恢复失效".to_string())
    );
    assert_eq!(
        after_restore_asset.metadata_revision,
        before_restore_revision + 1
    );
}

#[test]
fn set_frame_structure_diff_versions_acceptance_and_tag_invalidation() {
    let mut workspace = make_workspace();
    let mut admin = workspace.start_core();
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let (asset, mut s1, mut s2) =
        setup_frame_structure_asset(&mut admin, &workspace.runtime, &root_id);
    frame_structure_dry_run_and_validation(&mut admin, &mut s1, &asset);
    let v2 = frame_structure_formal_update_and_conflict(&mut admin, &mut s1, &mut s2, &asset);
    let v3 = frame_structure_restore_and_history(&mut admin, &mut s1, &asset, &asset.v1, &v2);
    frame_structure_tag_invalidation(
        &workspace.library,
        &mut admin,
        &mut s1,
        &asset,
        &asset.v1,
        &v3,
    );
    workspace.stop_core();
}

// ---------------------------------------------------------------------------
// assets.move
// ---------------------------------------------------------------------------
