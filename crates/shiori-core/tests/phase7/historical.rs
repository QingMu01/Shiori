use super::*;

#[test]
fn historical_mvp_v4_library_upgrades_to_v23_with_backup_and_new_capabilities() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (mut ws, seed) = Workspace::start_historical(tmp, HISTORICAL_MVP_SCHEMA_VERSION);
    let info = ws.admin.admin_server_info().expect("server info");
    assert_eq!(info.server.library_schema_version, 23);
    assert_eq!(info.server.library_id, seed.library_id);

    // Pre-migration backup exists and contains the untouched v4 catalog.
    let backups = migration_backups(&ws.library, "migration-v4-to-v23-");
    assert_eq!(
        backups.len(),
        1,
        "expected one migration backup: {backups:?}"
    );
    let backup_dir = &backups[0];
    assert!(backup_dir.join("catalog.db").is_file());
    assert!(backup_dir.join("library.json").is_file());
    {
        let backup_db = Connection::open(backup_dir.join("catalog.db")).expect("backup db");
        assert_eq!(schema_migration_version(&backup_db), 4);
        let count: i64 = backup_db
            .query_row("SELECT COUNT(*) FROM assets", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 2);
        assert!(!table_exists(&backup_db, "asset_rights"));
    }
    let backup_meta: Value =
        serde_json::from_slice(&fs::read(backup_dir.join("library.json")).unwrap()).unwrap();
    assert_eq!(backup_meta["schema_version"], json!(4));
    assert_eq!(backup_meta["library_id"], json!(seed.library_id));
    let meta: Value =
        serde_json::from_slice(&fs::read(ws.library.join("library.json")).unwrap()).unwrap();
    assert_eq!(meta["schema_version"], json!(23));

    // All later schema objects exist and rights were seeded for old assets.
    let db = open_db(&ws.library);
    for table in [
        "asset_rights",
        "asset_rights_history",
        "access_rules",
        "content_profiles",
        "content_units",
        "timed_tracks",
        "media_frames",
        "media_index_state",
        "candidate_sets",
        "transfer_receipts",
        "conflict_decisions",
        "asset_classes",
    ] {
        assert!(table_exists(&db, table), "missing table {table}");
    }
    let rights_rows: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM asset_rights WHERE revision = 1 AND updated_by_json LIKE '%schema_v17_seed%'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(rights_rows, 2);

    // Old assets remain fully readable with preserved technical facts.
    let effect = asset_by_code(&seed, "A");
    let hidden = asset_by_code(&seed, "D");
    let effect_view = ws.get_asset(&effect.asset_id);
    assert_eq!(effect_view.version.frame_map.frames.len(), 8);
    assert!(effect_view.version.frame_map.frames[7].empty);
    assert_eq!(effect_view.version.sequences[0].fps, Some(12.0));
    assert_eq!(
        effect_view.version.file_refs[0].blob_sha256,
        effect.blob_sha256
    );
    assert_eq!(effect_view.metadata.fields.series.as_deref(), Some(SERIES));
    let hidden_view = ws.get_asset(&hidden.asset_id);
    assert_eq!(hidden_view.asset_class, AssetClass::StaticImage);
    let search = wait_search_ids(
        &mut ws.admin,
        Some("向上爆发"),
        SearchFilters::default(),
        &[effect.asset_id.as_str(), hidden.asset_id.as_str()],
    );
    assert_eq!(search.items.len(), 2);
    let frame_filter = ws
        .admin
        .assets_search(&SearchParams {
            filters: SearchFilters {
                asset_class: Some(AssetClass::FrameSequence),
                ..SearchFilters::default()
            },
            ..SearchParams::default()
        })
        .expect("frame filter search");
    assert_eq!(frame_filter.items.len(), 1);
    assert_eq!(frame_filter.items[0].asset_id, effect.asset_id);
    let facets = ws
        .admin
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec!["series".to_string(), "asset_class".to_string()]),
        })
        .expect("facets");
    let series_facet = facets
        .fields
        .iter()
        .find(|field| field.name == "series")
        .expect("series facet");
    assert_eq!(series_facet.values[0].value, SERIES);
    assert_eq!(series_facet.values[0].count, 2);

    // Preview rendering and manifest export still work on migrated blobs.
    let preview = ws
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id: effect.asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f01".to_string()),
            frame_selector: None,
            background: Some(PreviewBackground::Checkerboard),
            columns: None,
        })
        .expect("preview legacy asset");
    assert_eq!(preview.frames.len(), 1);
    assert_eq!(preview.frames[0].frame_key, "f01");
    let preview_read = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: preview.preview_id.clone(),
            max_size: None,
        })
        .expect("read preview");
    let image_bytes = base64::engine::general_purpose::STANDARD
        .decode(&preview_read.data_base64)
        .expect("decode preview");
    assert_eq!(
        shiori_core::process::auth::sha256_hex(&image_bytes),
        preview_read.image_sha256
    );
    let export = export_and_verify(
        &mut ws,
        &effect.asset_id,
        Some(&effect.version_id),
        frames_spec(),
        "legacy-v4-frames",
    );
    assert_eq!(export.success_count, 1);
    assert!(export.items[0].output_count >= 7);
    let list = ws
        .admin
        .deliveries_list(&DeliveriesListParams::default())
        .expect("deliveries list");
    assert_eq!(list.deliveries.len(), 1);

    let old_job = ws
        .admin
        .jobs_get(&GetJobParams {
            job_id: seed.old_job_id.clone(),
        })
        .expect("old job readable");
    assert_eq!(old_job.status, JobStatus::Succeeded);
    assert_eq!(old_job.kind, JobKind::ImportCommit);

    // Rerun the MVP import task against the upgraded library.
    ws.write("rerun/mvp_rerun.png", &seeded_png(64, 64, 77));
    let (rerun_asset, _) = ws.import_one(item_with(
        "rerun/mvp_rerun.png",
        Some("/rerun/mvp"),
        Some(metadata_fields(
            "MVP 复跑",
            "升级后复跑 MVP 导入",
            "复跑导入测试。",
            "series-mvp",
            &["复跑"],
        )),
        Some(single_structure()),
        None,
    ));
    wait_search_ids(
        &mut ws.admin,
        Some("MVP 复跑"),
        SearchFilters::default(),
        &[rerun_asset.as_str()],
    );

    verify_upgraded_capabilities(&mut ws, &seed);
}

#[test]
fn historical_v1_v14_library_upgrades_and_reruns_old_tasks() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let (mut ws, seed) = Workspace::start_historical(tmp, HISTORICAL_V1_SCHEMA_VERSION);
    let info = ws.admin.admin_server_info().expect("server info");
    assert_eq!(info.server.library_schema_version, 23);
    let backups = migration_backups(&ws.library, "migration-v14-to-v23-");
    assert_eq!(
        backups.len(),
        1,
        "expected one migration backup: {backups:?}"
    );
    {
        let backup_db = Connection::open(backups[0].join("catalog.db")).expect("backup db");
        assert_eq!(schema_migration_version(&backup_db), 14);
        assert!(table_exists(&backup_db, "output_roots"));
        assert!(!table_exists(&backup_db, "asset_rights"));
        assert!(!table_exists(&backup_db, "conflict_decisions"));
    }
    let backup_meta: Value =
        serde_json::from_slice(&fs::read(backups[0].join("library.json")).unwrap()).unwrap();
    assert_eq!(backup_meta["schema_version"], json!(14));
    assert_eq!(backup_meta["library_id"], json!(seed.library_id));

    let effect = asset_by_code(&seed, "A");
    let hidden = asset_by_code(&seed, "D");
    let old_job = ws
        .admin
        .jobs_get(&GetJobParams {
            job_id: seed.old_job_id.clone(),
        })
        .expect("old analysis job");
    assert_eq!(old_job.status, JobStatus::Succeeded);
    assert_eq!(old_job.kind, JobKind::AnalysisBatch);
    let JobResult::AnalysisBatch(batch) = old_job.result.expect("old batch result") else {
        panic!("expected analysis_batch result");
    };
    assert_eq!(batch.task_kind, TaskKind::SemanticAnalysis);
    assert_eq!(batch.items[0].asset_id, effect.asset_id);

    // Old asset search/preview/export and a rerun of the v1 analysis task.
    let search = wait_search_ids(
        &mut ws.admin,
        Some("向上爆发"),
        SearchFilters::default(),
        &[effect.asset_id.as_str(), hidden.asset_id.as_str()],
    );
    assert_eq!(search.items.len(), 2);
    let preview = ws
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id: hidden.asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("legacy preview");
    assert_eq!(preview.frames.len(), 1);
    export_and_verify(
        &mut ws,
        &effect.asset_id,
        Some(&effect.version_id),
        frames_spec(),
        "legacy-v14-frames",
    );
    export_and_verify(
        &mut ws,
        &effect.asset_id,
        Some(&effect.version_id),
        source_files_spec(),
        "legacy-v14-source",
    );

    let stub = ProviderStub::start();
    configure_provider(
        &mut ws.admin,
        "v1-semantic",
        &stub.endpoint,
        "v1-model",
        "1",
        vec![TaskKind::SemanticAnalysis],
        1,
        AnalysisProviderDeployment::External,
    );
    ws.admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(10_000),
                max_concurrency: Some(2),
            },
            None,
        )
        .expect("settings");
    set_policy(
        &mut ws.admin,
        TaskKind::SemanticAnalysis,
        "v1-semantic",
        true,
    );
    let semantic_job_id = submit_batch(
        &mut ws.admin,
        TaskKind::SemanticAnalysis,
        vec![effect.asset_id.clone()],
    );
    let job = wait_job(&mut ws.admin, &semantic_job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    assert_eq!(
        stub.calls_with_task_model("semantic_analysis", "v1-model"),
        1
    );
    let JobResult::AnalysisBatch(rerun) = job.result.expect("rerun result") else {
        panic!("expected batch result");
    };
    assert_eq!(rerun.counts.succeeded, 1);

    verify_upgraded_capabilities(&mut ws, &seed);
}

#[test]
fn historical_migration_failure_rolls_back_and_newer_schema_exits_code_4() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = tmp.path();
    let library = base.join("library");
    let seed = create_historical_library(&library, HISTORICAL_V1_SCHEMA_VERSION)
        .expect("historical v14 library");
    {
        let db = Connection::open(library.join("catalog.db")).expect("catalog");
        db.execute("CREATE TABLE transfer_receipts(x TEXT)", [])
            .expect("inject conflicting table");
    }
    let runtime = base.join("runtime");
    let log = base.join("failed-core.log");
    let output = Command::new(shiori_testkit::shiori_core_bin!())
        .args([
            "--library",
            library.to_str().unwrap(),
            "--runtime-dir",
            runtime.to_str().unwrap(),
        ])
        .envs(base_envs())
        .output()
        .expect("run failing core");
    assert!(!output.status.success());
    assert_ne!(output.status.code(), Some(4));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("failed to apply library migration"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    {
        let db = Connection::open(library.join("catalog.db")).expect("catalog");
        assert_eq!(schema_migration_version(&db), 14);
        assert!(table_exists(&db, "transfer_receipts"));
        assert!(!table_exists(&db, "job_history"));
        let columns: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('transfer_receipts')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(columns, 1);
    }
    let meta: Value =
        serde_json::from_slice(&fs::read(library.join("library.json")).unwrap()).unwrap();
    assert_eq!(meta["schema_version"], json!(14));
    assert_eq!(
        migration_backups(&library, "migration-v14-to-v23-").len(),
        1
    );

    // Removing the conflict lets the next startup migrate and take another
    // pre-migration backup.
    {
        let db = Connection::open(library.join("catalog.db")).expect("catalog");
        db.execute("DROP TABLE transfer_receipts", []).unwrap();
    }
    let mut ws = Workspace::attach(base, &library, &runtime, &log, &base_envs());
    let info = ws.admin.admin_server_info().expect("info");
    assert_eq!(info.server.library_schema_version, 23);
    assert_eq!(info.server.library_id, seed.library_id);
    assert_eq!(
        migration_backups(&library, "migration-v14-to-v23-").len(),
        2
    );
    let effect = asset_by_code(&seed, "A");
    assert_eq!(ws.get_asset(&effect.asset_id).asset_id, effect.asset_id);
    ws.stop();

    // A library newer than this build is rejected with exit code 4 and left
    // untouched (no backup directory, metadata unchanged).
    let future = base.join("future-library");
    fs::create_dir_all(&future).unwrap();
    let future_meta = json!({
        "library_id": "40000000-0000-4000-8000-000000000000",
        "schema_version": 24,
        "created_at": "2026-12-24T00:00:00Z",
    });
    fs::write(
        future.join("library.json"),
        serde_json::to_vec_pretty(&future_meta).unwrap(),
    )
    .unwrap();
    fs::copy(library.join("catalog.db"), future.join("catalog.db")).unwrap();
    let future_runtime = base.join("future-runtime");
    let output = Command::new(shiori_testkit::shiori_core_bin!())
        .args([
            "--library",
            future.to_str().unwrap(),
            "--runtime-dir",
            future_runtime.to_str().unwrap(),
        ])
        .envs(base_envs())
        .output()
        .expect("run future-schema core");
    assert_eq!(output.status.code(), Some(4));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("newer than supported"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let unchanged: Value =
        serde_json::from_slice(&fs::read(future.join("library.json")).unwrap()).unwrap();
    assert_eq!(unchanged["schema_version"], json!(24));
    assert!(!future.join("backups").exists());

    // The database can also be ahead of this build while library.json still
    // reports the previous schema; the DB check must reject it with code 4.
    let future_db = base.join("future-db-library");
    fs::create_dir_all(&future_db).unwrap();
    let mut future_db_meta: Value =
        serde_json::from_slice(&fs::read(library.join("library.json")).unwrap()).unwrap();
    future_db_meta["schema_version"] = json!(23);
    fs::write(
        future_db.join("library.json"),
        serde_json::to_vec_pretty(&future_db_meta).unwrap(),
    )
    .unwrap();
    fs::copy(library.join("catalog.db"), future_db.join("catalog.db")).unwrap();
    {
        let db = Connection::open(future_db.join("catalog.db")).expect("future db");
        db.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (24, '2026-12-24T00:00:00Z')",
            [],
        )
        .expect("insert future migration");
    }
    let future_db_runtime = base.join("future-db-runtime");
    let output = Command::new(shiori_testkit::shiori_core_bin!())
        .args([
            "--library",
            future_db.to_str().unwrap(),
            "--runtime-dir",
            future_db_runtime.to_str().unwrap(),
        ])
        .envs(base_envs())
        .output()
        .expect("run future-db core");
    assert_eq!(output.status.code(), Some(4));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("newer than supported"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let future_db_unchanged: Value =
        serde_json::from_slice(&fs::read(future_db.join("library.json")).unwrap()).unwrap();
    assert_eq!(future_db_unchanged["schema_version"], json!(23));
    assert!(!future_db.join("backups").exists());
}
