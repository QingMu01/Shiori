use super::support::*;
use super::*;

#[test]
fn poison_derived_outbox_does_not_block_later_entries_or_index_rebuild() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (mut proc, mut admin) = start_core(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);
    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");

    // Import the soon-to-be-poison asset while derived processing is paused.
    let plan_a = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: ImportManifest {
                    items: vec![samples::sample_manifest_item(SampleCode::A)],
                },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan A");
    let commit_a = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan_a.draft_id,
            },
            None,
        )
        .expect("commit A");
    let job_a = wait_job(&mut admin, &commit_a.job_id);
    let JobResult::ImportCommit(result_a) = job_a.result.expect("job A result") else {
        panic!("expected import_commit job result");
    };
    let a_asset = result_a.items[0].asset_id.clone().unwrap();
    let a_version = result_a.items[0].version_id.clone().unwrap();

    admin
        .call_value(
            "assets.trash",
            json!({"items": [{"asset_id": a_asset}]}),
            None,
        )
        .expect("trash A");
    // Delete A's blob while its preview outbox entry is still pending, making
    // that entry fail deterministically. Stop Core first so Windows does not
    // block deleting a file the worker may hold open; derived pause persists.
    proc.stop();
    let a_blob_sha: String = {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        db.query_row(
            "SELECT blob_sha256 FROM version_file_refs WHERE version_id = ?1 LIMIT 1",
            rusqlite::params![a_version],
            |row| row.get(0),
        )
        .unwrap()
    };
    let a_blob_path = library
        .join("blobs")
        .join(&a_blob_sha[..2])
        .join(&a_blob_sha[2..4])
        .join(&a_blob_sha);
    fs::remove_file(&a_blob_path).expect("remove poison blob");
    let (mut proc, mut admin) = start_core(&library, &runtime, &log);

    // Import a healthy asset whose outbox entries sit behind the poison entry.
    let plan_d = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest: ImportManifest {
                    items: vec![samples::sample_manifest_item(SampleCode::D)],
                },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan D");
    let commit_d = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan_d.draft_id,
            },
            None,
        )
        .expect("commit D");
    let job_d = wait_job(&mut admin, &commit_d.job_id);
    let JobResult::ImportCommit(result_d) = job_d.result.expect("job D result") else {
        panic!("expected import_commit job result");
    };
    let d_asset = result_d.items[0].asset_id.clone().unwrap();
    let d_version = result_d.items[0].version_id.clone().unwrap();

    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    wait_outbox_drained(&library);

    let db = Connection::open(library.join("catalog.db")).unwrap();
    let (attempts, acknowledged): (i64, Option<String>) = db
        .query_row(
            "SELECT attempts, acknowledged_at FROM outbox
             WHERE kind = 'derived.preview' AND payload_json LIKE ?1",
            rusqlite::params![format!("%{a_version}%")],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("poison outbox row");
    assert!(
        attempts >= 3,
        "poison entry should record attempts before being skipped"
    );
    assert!(
        acknowledged.is_some(),
        "poison entry must be acknowledged instead of blocking the queue"
    );
    let d_preview_count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM derived_outputs
             WHERE version_id = ?1 AND output_kind = 'preview'",
            rusqlite::params![d_version],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(d_preview_count, 1);
    drop(db);

    // The repository index recovers and the healthy asset is searchable.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let indexed: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM search_documents WHERE asset_id = ?1",
                rusqlite::params![d_asset],
                |row| row.get(0),
            )
            .unwrap();
        if indexed == 1 {
            break;
        }
        assert!(Instant::now() < deadline, "search index did not recover");
        std::thread::sleep(Duration::from_millis(25));
    }
    let search = admin
        .call_value(
            "assets.search",
            json!({"query": "向上爆发", "limit": 10}),
            None,
        )
        .expect("search after poison");
    let items = search["items"].as_array().expect("search items");
    assert!(
        items
            .iter()
            .any(|item| item["asset_id"].as_str() == Some(d_asset.as_str()))
    );
    assert!(
        !items
            .iter()
            .any(|item| item["asset_id"].as_str() == Some(a_asset.as_str()))
    );
    proc.stop();
}
