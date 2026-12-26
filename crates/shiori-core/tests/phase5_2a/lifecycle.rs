use super::support::*;
use super::*;

#[test]
fn timed_export_and_save_as_cancel_cleanup() {
    if !require_ffmpeg_or_skip("timed cancel test") {
        return;
    }
    let gate_tmp = tempfile::tempdir().expect("gate tempdir");
    let gate_dir = gate_tmp.path().join("export-gate");
    let gate_env = gate_dir.to_string_lossy().into_owned();
    let mut ws = Workspace::start_env(&[
        ("SHIORI_TEST_EXPORT_STAGE_GATE_DIR", gate_env.as_str()),
        ("SHIORI_TEST_BLOB_STAGING_DELAY_MS", "200"),
    ]);
    fs::create_dir_all(ws.root.join("media")).unwrap();
    let clip_path = ws.root.join("media/clip.mkv");
    generate_clip(&clip_path, CLIP_FRAMES, CLIP_SEED);
    let (asset_id, version_id) = ws.import_one("media/clip.mkv");
    let rate = Rational::new(24, 1);
    let spec = timed_spec(3200, 3700, rate);
    let export_target = ws._tmp.path().join("cancel-export");
    fs::create_dir_all(&export_target).unwrap();
    let submit = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: export_target.to_string_lossy().into_owned(),
                relative_dir: Some("out".to_string()),
                spec: Some(ExportSpec {
                    mode: Some(ExportMode::TimedFrames),
                    format: Some(ExportFormat::Png),
                    selection: None,
                    timed: Some(spec.clone()),
                }),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: Some(version_id.clone()),
                }],
            },
            Some("cancel-timed-export"),
        )
        .expect("submit cancel export");
    ws.wait_job_status(&submit.job_id, JobStatus::Running);
    ws.admin
        .jobs_cancel(&CancelJobParams {
            job_id: submit.job_id.clone(),
            reason: Some("cancel timed export".to_string()),
        })
        .expect("cancel export job");
    let export_gate = gate_dir.join(&submit.job_id);
    fs::create_dir_all(&export_gate).expect("create export gate dir");
    fs::write(export_gate.join("release-1"), b"release").expect("release export gate");
    let job = ws.wait_job(&submit.job_id);
    assert_eq!(job.status, JobStatus::Cancelled, "{job:?}");
    let delivery = ws
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: None,
        })
        .expect("cancelled delivery");
    assert_eq!(delivery.delivery.status, DeliveryStatus::Failed);
    assert_eq!(
        delivery.delivery.error.as_ref().unwrap().details["reason"],
        json!("job_cancelled")
    );
    assert!(!export_target.join("out").exists());
    assert!(
        !export_target
            .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
            .exists()
    );
    assert!(
        !ws.library
            .join("derived/jobs/export")
            .join(&submit.job_id)
            .exists()
    );

    // Cancelled timed save-as leaves no asset/version and cleans job staging.
    let save_submit = ws
        .admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                selection: Some(SaveAsSelection {
                    scope: Some(SelectionScope::Timed),
                    sequence: None,
                    frame_keys: None,
                    timing: None,
                    timed: Some(spec),
                }),
                placement: Some(Placement {
                    path: "/cancelled-timed".to_string(),
                }),
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            Some("cancel-timed-save-as"),
        )
        .expect("submit cancel save-as");
    ws.wait_job_status(&save_submit.job_id, JobStatus::Running);
    ws.admin
        .jobs_cancel(&CancelJobParams {
            job_id: save_submit.job_id.clone(),
            reason: Some("cancel timed save-as".to_string()),
        })
        .expect("cancel save-as job");
    let save_job = ws.wait_job(&save_submit.job_id);
    assert_eq!(save_job.status, JobStatus::Cancelled, "{save_job:?}");
    let db = Connection::open(ws.library.join("catalog.db")).unwrap();
    let asset_count: i64 = db
        .query_row("SELECT COUNT(*) FROM assets", [], |row| row.get(0))
        .unwrap();
    assert_eq!(asset_count, 1);
    let placed_count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM assets WHERE placement_path = '/cancelled-timed'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(placed_count, 0);
    assert!(
        !ws.library
            .join("derived/jobs/save_as")
            .join(&save_submit.job_id)
            .exists()
    );
    ws.stop();
}

#[test]
fn timed_restore_clears_derived_and_rebuilds_track_and_preview() {
    if !require_ffmpeg_or_skip("timed restore test") {
        return;
    }
    let mut ws = Workspace::start();
    fs::create_dir_all(ws.root.join("media")).unwrap();
    let clip_path = ws.root.join("media/clip.mkv");
    generate_clip(&clip_path, CLIP_FRAMES, CLIP_SEED);
    let (asset_id, version_id) = ws.import_one("media/clip.mkv");
    let rate = Rational::new(24, 1);
    let preview = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: None,
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 0,
            end_ms: 500,
            sample_rate_hz: rate,
            columns: None,
            background: Some(PreviewBackground::Checkerboard),
            inline: None,
        })
        .expect("preview before backup");
    assert_eq!(preview.preview.frames.len(), 12);
    let unique_extracted: std::collections::BTreeSet<u32> = preview
        .preview
        .frames
        .iter()
        .filter_map(|frame| frame.decode_index)
        .collect();
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let frames: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM media_frames WHERE version_id = ?1 AND pixel_sha256 IS NOT NULL",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            frames as usize >= unique_extracted.len(),
            "preview extraction and media index sampling persist frame digests"
        );
    }

    let backup_dir = ws._tmp.path().join("backup-timed");
    let backup = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            Some("backup-timed"),
        )
        .expect("backup timed");
    let restore_target = ws._tmp.path().join("restored-timed-library");
    let restore = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup.path.clone(),
                target_path: restore_target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(backup.snapshot_sha256.clone()),
            },
            Some("restore-timed"),
        )
        .expect("restore timed");
    assert!(restore.derived_cleared);
    ws.stop();
    {
        let db = Connection::open(restore_target.join("catalog.db")).unwrap();
        for table in [
            "timed_tracks",
            "media_frames",
            "media_checkpoints",
            "content_profiles",
        ] {
            let count: i64 = db
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, 0, "restore should clear {table}");
        }
    }
    let restore_runtime = ws._tmp.path().join("restored-timed-runtime");
    let restore_log = ws._tmp.path().join("restored-timed-core.log");
    let (mut proc, mut restored_admin) = CoreServer::start(
        &shiori_testkit::shiori_core_bin!(),
        &restore_target,
        &restore_runtime,
        &restore_log,
        &[("SHIORI_ALLOW_TEST_FAULTS", "1")],
    );
    let inspect = restored_admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect after restore");
    assert_eq!(inspect.profile.parse_state, ContentParseState::Parsed);
    assert_eq!(inspect.tracks.len(), 1);
    assert_eq!(inspect.tracks[0].track_id, "v0");
    assert!(inspect.tracks[0].width == Some(CLIP_WIDTH));
    {
        let db = Connection::open(restore_target.join("catalog.db")).unwrap();
        let frames: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM media_frames WHERE version_id = ?1",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            frames >= 90,
            "lazy rebuild should restore frame rows: {frames}"
        );
    }
    let rebuilt = restored_admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: None,
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 3200,
            end_ms: 3700,
            sample_rate_hz: rate,
            columns: None,
            background: Some(PreviewBackground::Checkerboard),
            inline: None,
        })
        .expect("preview after restore");
    assert_eq!(rebuilt.preview.frames.len(), 12);
    let read = restored_admin
        .previews_read(&PreviewReadParams {
            preview_id: rebuilt.preview.preview_id.clone(),
            max_size: None,
        })
        .expect("read rebuilt preview");
    assert_eq!(read.mime, "image/png");
    proc.stop();
}

// ---------------------------------------------------------------------------
// Phase 5.2A review regression tests
// ---------------------------------------------------------------------------

#[test]
fn timed_restore_version_preserves_timed_media_class() {
    if !require_ffmpeg_or_skip("restore_version timed class") {
        return;
    }
    let mut ws = Workspace::start();
    fs::create_dir_all(ws.root.join("media")).unwrap();
    generate_clip(&ws.root.join("media/clip.mkv"), CLIP_FRAMES, CLIP_SEED);
    let (asset_id, timed_version) = ws.import_one("media/clip.mkv");
    ws.write("docs/note.txt", b"replacement text for timed asset");
    let root_id = ws.add_root();
    let replaced = ws
        .admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset_id.clone(),
                expected_version: timed_version.clone(),
                root_id: Some(root_id),
                upload_id: None,
                source: "docs/note.txt".to_string(),
                files: None,
                frame_structure: None,
                reuse_frame_structure: None,
                dry_run: None,
            },
            Some("replace-timed-with-doc"),
        )
        .expect("replace timed with document");
    assert!(replaced.applied);
    let doc_version = replaced.new_version_id.clone().expect("doc version");
    assert_eq!(ws.get_asset(&asset_id).asset_class, AssetClass::Document);
    let historical_preview = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: Some(timed_version.clone()),
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 3200,
            end_ms: 3700,
            sample_rate_hz: Rational::new(24, 1),
            columns: None,
            background: None,
            inline: None,
        })
        .expect("historical timed version preview after class-changing replace");
    assert_eq!(historical_preview.preview.frames.len(), 12);
    let dry_run = ws
        .admin
        .assets_restore_version(
            &RestoreVersionParams {
                asset_id: asset_id.clone(),
                expected_version: doc_version.clone(),
                version_id: timed_version.clone(),
                dry_run: Some(true),
            },
            None,
        )
        .expect("dry run restore timed");
    assert_eq!(dry_run.status, RestoreVersionStatus::WouldRestore);
    let plan = dry_run.plan.as_ref().expect("restore plan");
    assert_eq!(plan.asset_class, AssetClass::TimedMedia);
    let restored = ws
        .admin
        .assets_restore_version(
            &RestoreVersionParams {
                asset_id: asset_id.clone(),
                expected_version: doc_version,
                version_id: timed_version,
                dry_run: None,
            },
            Some("restore-timed-version"),
        )
        .expect("restore timed version");
    assert!(restored.applied);
    assert_eq!(ws.get_asset(&asset_id).asset_class, AssetClass::TimedMedia);
    let preview = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: Some(restored.current_version_id.clone()),
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 3200,
            end_ms: 3700,
            sample_rate_hz: Rational::new(24, 1),
            columns: None,
            background: None,
            inline: None,
        })
        .expect("timed preview after restore_version");
    assert_eq!(preview.preview.frames.len(), 12);
    let target = ws._tmp.path().join("restored-timed-export");
    fs::create_dir_all(&target).unwrap();
    let submit = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: target.to_string_lossy().into_owned(),
                relative_dir: Some("out".to_string()),
                spec: Some(ExportSpec {
                    mode: Some(ExportMode::TimedFrames),
                    format: Some(ExportFormat::Png),
                    selection: None,
                    timed: Some(timed_spec(3200, 3700, Rational::new(24, 1))),
                }),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: Some(restored.current_version_id.clone()),
                }],
            },
            Some("restored-timed-export"),
        )
        .expect("submit timed export after restore");
    assert_eq!(submit.items[0].asset_class, AssetClass::TimedMedia);
    let job = ws.wait_job(&submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    ws.stop();
}
