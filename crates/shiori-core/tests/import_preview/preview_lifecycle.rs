use super::support::*;
use super::*;

#[test]
fn preview_versions_trash_and_purge_semantics() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (mut proc, mut admin) = start_core(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);
    let manifest = ImportManifest {
        items: vec![samples::sample_manifest_item(SampleCode::D)],
    };
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest,
                upload_id: None,
                preview_options: None,
            },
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
    let job = wait_job(&mut admin, &commit.job_id);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    let asset_id = result.items[0].asset_id.clone().unwrap();
    let version1 = result.items[0].version_id.clone().unwrap();

    let get1 = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("version1 preview");

    let replaced = admin
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                asset_id: asset_id.clone(),
                expected_version: version1.clone(),
                root_id: Some(root_id),
                source: "d/upward_burst.png".to_string(),
                frame_structure: None,
                dry_run: None,
                files: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace content");
    let version2 = replaced.new_version_id.clone().unwrap();
    assert_ne!(version1, version2);

    // Same frame in a new version gets a new preview id/fingerprint.
    let get2 = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("version2 preview");
    assert_ne!(get1.preview_id, get2.preview_id);
    assert_ne!(get1.frames[0].fingerprint, get2.frames[0].fingerprint);
    assert_eq!(get1.frames[0].pixel_sha256, get2.frames[0].pixel_sha256);
    assert_eq!(get2.version_id, version2);

    // Old version preview remains readable.
    let old = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: Some(version1.clone()),
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("old version preview");
    assert_eq!(old.preview_id, get1.preview_id);
    admin
        .previews_read(&PreviewReadParams {
            preview_id: old.preview_id,
            max_size: None,
        })
        .expect("read old preview");

    // Trashed assets allow explicit preview access.
    admin
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash");
    let trashed = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("trashed preview");
    assert_eq!(trashed.preview_id, get2.preview_id);
    admin
        .previews_read(&PreviewReadParams {
            preview_id: trashed.preview_id,
            max_size: None,
        })
        .expect("read trashed preview");

    // Purged assets are not found for get/read.
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        db.execute(
            "UPDATE assets SET lifecycle = 'purged' WHERE asset_id = ?1",
            rusqlite::params![asset_id],
        )
        .unwrap();
    }
    let purged_get = expect_api_error(admin.previews_get(&PreviewsGetParams {
        asset_id: asset_id.clone(),
        version_id: None,
        kind: PreviewKind::Frame,
        sequence: None,
        frame_key: None,
        frame_selector: None,
        background: Some(PreviewBackground::Dark),
        columns: None,
    }));
    assert_eq!(purged_get.code, ErrorCode::NotFound);
    let purged_read = expect_api_error(admin.previews_read(&PreviewReadParams {
        preview_id: get2.preview_id,
        max_size: None,
    }));
    assert_eq!(purged_read.code, ErrorCode::NotFound);

    proc.stop();
}
