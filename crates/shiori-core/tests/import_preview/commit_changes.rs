use super::support::*;
use super::*;

#[test]
fn import_commit_source_changes_partial_jobs_and_root_removal() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (mut proc, mut admin) = start_core(&library, &runtime, &log);
    let root_a = add_root(&mut admin, &samples_root);
    let duplicate = expect_api_error(admin.admin_import_root_add(
        &AddImportRootParams {
            path: samples_root.to_string_lossy().into_owned(),
            label: None,
        },
        None,
    ));
    assert_eq!(duplicate.code, ErrorCode::Conflict);

    // Plan A and D, then alter A, delete D? Test partial change.
    let manifest = ImportManifest {
        items: vec![
            samples::sample_manifest_item(SampleCode::A),
            samples::sample_manifest_item(SampleCode::D),
        ],
    };
    let plan_a = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_a.clone()),
                manifest: manifest.clone(),
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan a");
    // Modify A source bytes after plan -> commit conflict; D succeeds.
    let a_path = samples_root.join("a/upward_burst.png");
    let mut bytes = fs::read(&a_path).unwrap();
    bytes.push(0);
    fs::write(&a_path, bytes).unwrap();
    let commit_a = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan_a.draft_id.clone(),
            },
            None,
        )
        .expect("commit partial");
    let job_a = wait_job(&mut admin, &commit_a.job_id);
    assert_eq!(job_a.status, JobStatus::Partial);
    assert_eq!(job_a.progress.completed, 2);
    let JobResult::ImportCommit(result) = job_a.result.clone().unwrap() else {
        panic!("expected import_commit job result");
    };
    assert_eq!(result.success_count, 1);
    assert_eq!(result.failure_count, 1);
    assert!(!result.items[0].ok);
    assert_eq!(
        result.items[0].error.as_ref().unwrap().code,
        ErrorCode::Conflict
    );
    assert_eq!(
        result.items[0]
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("source_changed")
    );
    assert!(
        result.items[0]
            .error
            .as_ref()
            .unwrap()
            .details
            .contains_key("actual_sha256")
    );
    assert!(result.items[1].ok);

    // Restore A; plan again with two items, remove root before commit -> all
    // items out_of_scope root_not_authorized.
    fs::write(a_path, samples::atlas_png().unwrap()).unwrap();
    let plan_removed = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_a.clone()),
                manifest,
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan before root removal");
    admin
        .admin_import_root_remove(
            &shiori_api::RemoveImportRootParams {
                root_id: root_a.clone(),
            },
            None,
        )
        .expect("remove root");
    let commit_removed = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan_removed.draft_id.clone(),
            },
            None,
        )
        .expect("commit after root removed");
    let job_removed = wait_job(&mut admin, &commit_removed.job_id);
    assert_eq!(job_removed.status, JobStatus::Failed);
    let JobResult::ImportCommit(result) = job_removed.result.clone().unwrap() else {
        panic!("expected import_commit job result");
    };
    assert_eq!(result.success_count, 0);
    assert_eq!(result.failure_count, 2);
    for item in result.items {
        assert_eq!(item.error.as_ref().unwrap().code, ErrorCode::OutOfScope);
        assert_eq!(
            item.error
                .as_ref()
                .unwrap()
                .details
                .get("reason")
                .and_then(Value::as_str),
            Some("root_not_authorized")
        );
    }

    // File disappears: not_found.
    let root2 = add_root(&mut admin, &samples_root);
    let mut one = samples::sample_manifest();
    one.items.truncate(1);
    let plan_missing = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root2.clone()),
                manifest: one,
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan for deletion");
    fs::remove_file(samples_root.join("a/upward_burst.png")).unwrap();
    let commit_missing = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan_missing.draft_id,
            },
            None,
        )
        .expect("commit deleted source");
    let job_missing = wait_job(&mut admin, &commit_missing.job_id);
    assert_eq!(job_missing.status, JobStatus::Failed);
    let JobResult::ImportCommit(result) = job_missing.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    assert_eq!(
        result.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );

    proc.stop();
}
