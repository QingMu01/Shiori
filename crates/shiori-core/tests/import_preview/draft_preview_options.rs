use super::support::*;
use super::*;

#[test]
fn draft_preview_over_budget_is_skipped_without_failing_import_plan() {
    let (tmp, library, runtime, log, _samples_root) = make_workspace();
    let (mut proc, mut admin) = start_core(&library, &runtime, &log);
    let root = tmp.path().join("large-sheet");
    write_solid_png(&root.join("sheet.png"), 2048, 2048, [40, 80, 120, 255]);
    let root_id = add_root(&mut admin, &root);

    let frames: Vec<String> = (0..256).map(|index| format!("f{index:03}")).collect();
    let item = shiori_api::ImportManifestItem {
        source: "sheet.png".to_string(),
        files: None,
        metadata: None,
        placement: None,
        frame_structure: Some(FrameStructureSpec {
            mode: FrameStructureMode::Grid,
            grid: Some(shiori_api::GridSpec {
                columns: 16,
                rows: 16,
                origin: [0, 0],
                cell: [128, 128],
                gap: [0, 0],
                order: shiori_api::FrameOrder::RowMajor,
            }),
            empty_keys: None,
            frames: None,
            sequences: Some(vec![SequenceSpec {
                name: "default".to_string(),
                frames,
                fps: Some(12.0),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            }]),
        }),
    };

    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest: ImportManifest { items: vec![item] },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("large grid plan");
    assert_eq!(plan.success_count, 1, "{:?}", plan.items[0].error);
    assert_eq!(plan.failure_count, 0);
    let draft = plan.items[0].draft.as_ref().expect("draft");
    assert_eq!(draft.draft_previews.len(), 1);
    assert_eq!(draft.draft_previews[0].kind, PreviewKind::SlotOverlay);
    assert!(
        plan.items[0].warnings.iter().any(|warning| {
            warning.code == "draft_preview_skipped"
                && warning.details.get("kind").and_then(Value::as_str) == Some("filmstrip")
        }),
        "expected filmstrip skip warning: {:?}",
        plan.items[0].warnings
    );
    proc.stop();
}

#[test]
fn import_plan_can_skip_draft_preview_rendering() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (mut proc, mut admin) = start_core(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);
    let item = samples::sample_manifest_item(SampleCode::A);
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest: ImportManifest { items: vec![item] },
                upload_id: None,
                preview_options: Some(ImportPreviewOptions {
                    background: None,
                    columns: None,
                    render_previews: Some(false),
                }),
            },
            None,
        )
        .expect("plan without previews");
    assert_eq!(plan.success_count, 1, "{:?}", plan.items[0].error);
    let draft = plan.items[0].draft.as_ref().expect("draft");
    assert!(
        draft.draft_previews.is_empty(),
        "render_previews=false must skip draft PNG generation"
    );
    let job_id = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit draft without previews")
        .job_id;
    let job = wait_job(&mut admin, &job_id);
    assert_eq!(job.status, JobStatus::Succeeded);
    proc.stop();
}
