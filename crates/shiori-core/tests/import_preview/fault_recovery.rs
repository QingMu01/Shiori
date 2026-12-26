use super::support::*;
use super::*;

#[test]
fn import_job_fault_blob_staged_then_restart_recovers() {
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
    proc.stop();

    let (mut proc, mut admin) = start_core_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "import.after_blob_staged_before_tx",
            ),
        ],
    );
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit before fault");
    let status = proc
        .wait_exit(Duration::from_secs(8))
        .expect("core aborted");
    assert!(!status.success());
    // Blob is placed but no asset/version authority rows committed.
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let assets: i64 = db
            .query_row("SELECT COUNT(*) FROM assets", [], |row| row.get(0))
            .unwrap();
        assert_eq!(assets, 0);
        let blobs: i64 = db
            .query_row("SELECT COUNT(*) FROM blobs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(blobs, 0);
        let blob_files: i64 = walk_files(&library.join("blobs")).len() as i64;
        assert_eq!(blob_files, 1);
    }

    let (mut proc2, mut admin2) = start_core(&library, &runtime, &log);
    let job = wait_job(&mut admin2, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded);
    assert_eq!(job.progress.completed, 1);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    assert_eq!(result.success_count, 1);
    let asset_id = result.items[0].asset_id.clone().unwrap();
    let assets = admin2
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id,
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets get after recovery");
    assert_eq!(assets.success_count, 1);
    let blob_count: i64 = {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let assets: i64 = db
            .query_row("SELECT COUNT(*) FROM assets", [], |row| row.get(0))
            .unwrap();
        let versions: i64 = db
            .query_row("SELECT COUNT(*) FROM asset_versions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(assets, 1);
        assert_eq!(versions, 1);
        db.query_row("SELECT COUNT(*) FROM blobs", [], |row| row.get(0))
            .unwrap()
    };
    assert!(blob_count >= 1);
    proc2.stop();
}

#[test]
fn preview_outbox_fault_replay_produces_single_output() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (mut proc, mut admin) = start_core(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);
    let manifest = ImportManifest {
        items: vec![samples::sample_manifest_item(SampleCode::D)],
    };
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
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
    let version_id = result.items[0].version_id.clone().unwrap();
    wait_outbox_drained(&library);
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM derived_outputs WHERE version_id = ?1 AND output_kind = 'preview'",
                rusqlite::params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1, "D single should have one default frame preview");
    }
    proc.stop();

    // Simulate a preview outbox entry whose output write has not been
    // acknowledged: remove the index/file and insert a pending outbox row.
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        db.execute(
            "DELETE FROM derived_outputs WHERE version_id = ?1 AND output_kind = 'preview'",
            rusqlite::params![version_id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO outbox(kind, payload_json, created_at) VALUES ('derived.preview', ?1, ?2)",
            rusqlite::params![
                json!({"asset_id": asset_id, "version_id": version_id}).to_string(),
                shiori_core::storage::time::now_rfc3339()
            ],
        )
        .unwrap();
    }
    let _ = fs::remove_dir_all(library.join("derived"));

    let mut proc = spawn_core_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "derived.after_output_write_before_ack",
            ),
        ],
    );
    let status = proc
        .wait_exit(Duration::from_secs(8))
        .expect("core aborted");
    assert!(!status.success());
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM derived_outputs WHERE version_id = ?1 AND output_kind = 'preview'",
                rusqlite::params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
        let pending: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pending, 1);
    }

    let (mut proc2, mut admin2) = start_core(&library, &runtime, &log);
    wait_outbox_drained(&library);
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM derived_outputs WHERE version_id = ?1 AND output_kind = 'preview'",
                rusqlite::params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
        let pending: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pending, 0);
    }
    // Preview is ready through the helper and readable.
    let get = admin2
        .previews_get(&PreviewsGetParams {
            asset_id,
            version_id: Some(version_id),
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("previews.get");
    admin2
        .previews_read(&PreviewReadParams {
            preview_id: get.preview_id,
            max_size: None,
        })
        .expect("preview read");
    proc2.stop();
}
