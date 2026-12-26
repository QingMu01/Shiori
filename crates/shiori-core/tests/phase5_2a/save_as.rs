use super::support::*;
use super::*;

#[test]
fn save_as_timed_selection_errors_and_source_export_asset_class() {
    if !require_ffmpeg_or_skip("save-as timed error matrix") {
        return;
    }
    let mut ws = Workspace::start();
    fs::create_dir_all(ws.root.join("media")).unwrap();
    generate_clip(&ws.root.join("media/clip.mkv"), CLIP_FRAMES, CLIP_SEED);
    let (timed_id, timed_version) = ws.import_one("media/clip.mkv");
    ws.write("docs/note.txt", b"plain source document");
    let plan = ws.plan(vec![item("docs/note.txt")]);
    assert_eq!(plan.success_count, 1);
    let commit = ws.commit_plan(&plan);
    assert_eq!(commit.status, JobStatus::Succeeded, "{commit:?}");
    let JobResult::ImportCommit(commit) = commit.result.expect("result") else {
        panic!("expected import commit");
    };
    let text_id = commit.items[0].asset_id.clone().unwrap();
    let spec = timed_spec(0, 500, Rational::new(24, 1));
    let save_params = |asset_id: &str,
                       version_id: Option<&str>,
                       selection: Option<SaveAsSelection>,
                       path: &str| SaveAsParams {
        asset_id: asset_id.to_string(),
        version_id: version_id.map(str::to_string),
        selection,
        placement: Some(Placement {
            path: path.to_string(),
        }),
        metadata: None,
        delivery_id: None,
        delivery_item_index: None,
    };

    let required = expect_api_error(ws.admin.assets_save_as(
        &save_params(&timed_id, Some(&timed_version), None, "/err-required"),
        None,
    ));
    assert_eq!(required.code, ErrorCode::InvalidRequest);
    assert_eq!(required.details["field"], json!("selection.scope"));
    assert_eq!(
        required.details["reason"],
        json!("timed_selection_required")
    );

    let required_with_timed = expect_api_error(ws.admin.assets_save_as(
        &save_params(
            &timed_id,
            Some(&timed_version),
            Some(SaveAsSelection {
                scope: None,
                sequence: None,
                frame_keys: None,
                timing: None,
                timed: Some(spec.clone()),
            }),
            "/err-required-with-timed",
        ),
        None,
    ));
    assert_eq!(required_with_timed.code, ErrorCode::InvalidRequest);
    assert_eq!(
        required_with_timed.details["field"],
        json!("selection.scope")
    );
    assert_eq!(
        required_with_timed.details["reason"],
        json!("timed_selection_required")
    );

    let bad_track_spec = TimedSamplingSpec {
        track_id: Some("missing".to_string()),
        ..spec.clone()
    };
    let bad_track = expect_api_error(ws.admin.assets_save_as(
        &save_params(
            &timed_id,
            Some(&timed_version),
            Some(SaveAsSelection {
                scope: Some(SelectionScope::Timed),
                sequence: None,
                frame_keys: None,
                timing: None,
                timed: Some(bad_track_spec),
            }),
            "/err-bad-track",
        ),
        None,
    ));
    assert_eq!(bad_track.code, ErrorCode::InvalidRequest);
    assert_eq!(
        bad_track.details["field"],
        json!("selection.timed.track_id")
    );
    assert_eq!(bad_track.details["reason"], json!("track_not_found"));

    let timed_field_on_sequence = expect_api_error(ws.admin.assets_save_as(
        &save_params(
            &timed_id,
            Some(&timed_version),
            Some(SaveAsSelection {
                scope: Some(SelectionScope::Sequence),
                sequence: None,
                frame_keys: None,
                timing: None,
                timed: Some(spec.clone()),
            }),
            "/err-field-not-allowed",
        ),
        None,
    ));
    assert_eq!(timed_field_on_sequence.code, ErrorCode::InvalidRequest);
    assert_eq!(
        timed_field_on_sequence.details["field"],
        json!("selection.timed")
    );
    assert_eq!(
        timed_field_on_sequence.details["reason"],
        json!("field_not_allowed")
    );

    let timed_not_applicable = expect_api_error(ws.admin.assets_save_as(
        &save_params(
            &text_id,
            None,
            Some(SaveAsSelection {
                scope: Some(SelectionScope::Timed),
                sequence: None,
                frame_keys: None,
                timing: None,
                timed: Some(spec.clone()),
            }),
            "/err-timed-not-applicable",
        ),
        None,
    ));
    assert_eq!(timed_not_applicable.code, ErrorCode::InvalidRequest);
    assert_eq!(
        timed_not_applicable.details["field"],
        json!("selection.scope")
    );
    assert_eq!(
        timed_not_applicable.details["reason"],
        json!("timed_not_applicable")
    );
    let timed_not_applicable_omitted = expect_api_error(ws.admin.assets_save_as(
        &save_params(
            &text_id,
            None,
            Some(SaveAsSelection {
                scope: None,
                sequence: None,
                frame_keys: None,
                timing: None,
                timed: Some(spec),
            }),
            "/err-timed-not-applicable-omitted",
        ),
        None,
    ));
    assert_eq!(timed_not_applicable_omitted.code, ErrorCode::InvalidRequest);
    assert_eq!(
        timed_not_applicable_omitted.details["field"],
        json!("selection.scope")
    );
    assert_eq!(
        timed_not_applicable_omitted.details["reason"],
        json!("timed_not_applicable")
    );

    // Source export manifest records the bound version's actual asset class.
    let target = ws._tmp.path().join("source-doc-export");
    fs::create_dir_all(&target).unwrap();
    let submit = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: target.to_string_lossy().into_owned(),
                relative_dir: Some("out".to_string()),
                spec: Some(ExportSpec {
                    mode: Some(ExportMode::SourceFiles),
                    format: Some(ExportFormat::Png),
                    selection: None,
                    timed: None,
                }),
                items: vec![ExportItemRequest {
                    asset_id: text_id,
                    version_id: None,
                }],
            },
            Some("source-doc-export"),
        )
        .expect("submit document source export");
    let job = ws.wait_job(&submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let delivery = ws
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id,
            include_manifest: Some(true),
        })
        .expect("delivery get");
    let manifest: ExportManifest =
        serde_json::from_str(&delivery.manifest_json.expect("manifest")).unwrap();
    assert_eq!(manifest.items[0].source.asset_class, AssetClass::Document);
    assert_eq!(
        manifest.items[0]
            .source_format
            .as_ref()
            .map(|format| format.format_id.as_str()),
        Some("plain_text")
    );
    ws.stop();
}
