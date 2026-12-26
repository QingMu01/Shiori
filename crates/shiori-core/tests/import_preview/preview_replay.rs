use super::support::*;
use super::*;

#[test]
fn preview_draft_replay_and_derived_pause_resume() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (mut proc, mut admin) = start_core(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);
    let manifest = samples::sample_manifest();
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
    let dpv = plan.items[0].draft.as_ref().unwrap().draft_previews[0]
        .preview_id
        .clone();
    // Stop Core before clearing derived so Windows does not block deleting
    // files the worker held open; restart and verify the draft preview rebuilds
    // from plan + source.
    let derived_dir = library.join("derived");
    proc.stop();
    fs::remove_dir_all(&derived_dir).unwrap();
    let (mut proc, mut admin) = start_core(&library, &runtime, &log);
    admin
        .previews_read(&PreviewReadParams {
            preview_id: dpv.clone(),
            max_size: None,
        })
        .expect("rebuild draft preview after clearing derived");

    // Pause derived, commit, check job succeeds but committed preview cache
    // not generated; previews.read on a manifest-only preview yields conflict.
    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit while paused");
    let job = wait_job(&mut admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    let asset_id = result.items[0].asset_id.clone().unwrap();
    let get = admin
        .previews_get(&PreviewsGetParams {
            asset_id,
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("previews.get while paused");
    let paused_read = expect_api_error(admin.previews_read(&PreviewReadParams {
        preview_id: get.preview_id.clone(),
        max_size: None,
    }));
    assert_eq!(paused_read.code, ErrorCode::Conflict);
    assert_eq!(
        paused_read.details.get("reason").and_then(Value::as_str),
        Some("derived_paused")
    );
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(count >= 1);
    }
    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let pending: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        if pending == 0 {
            break;
        }
        assert!(Instant::now() < deadline, "outbox did not drain");
        std::thread::sleep(Duration::from_millis(30));
    }
    let read = admin
        .previews_read(&PreviewReadParams {
            preview_id: get.preview_id.clone(),
            max_size: None,
        })
        .expect("read after resume");
    assert_eq!(read.preview.preview_id, get.preview_id);
    assert!(!read.data_base64.is_empty());
    // Background preview output exists in derived dir; stop Core, clear derived,
    // restart and rebuild an identical manifest/png.
    let first_bytes = base64::engine::general_purpose::STANDARD
        .decode(&read.data_base64)
        .unwrap();
    proc.stop();
    fs::remove_dir_all(library.join("derived")).unwrap();
    let (mut proc, mut admin) = start_core(&library, &runtime, &log);
    let rebuilt = admin
        .previews_read(&PreviewReadParams {
            preview_id: get.preview_id.clone(),
            max_size: None,
        })
        .expect("rebuild committed preview");
    let second_bytes = base64::engine::general_purpose::STANDARD
        .decode(&rebuilt.data_base64)
        .unwrap();
    assert_eq!(first_bytes, second_bytes);
    assert_eq!(read.preview, rebuilt.preview);

    proc.stop();
}
