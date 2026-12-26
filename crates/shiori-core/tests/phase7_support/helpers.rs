use super::*;

pub(crate) fn asset_by_code<'a>(
    seed: &'a HistoricalLibrary,
    code: &str,
) -> &'a HistoricalSeedAsset {
    seed.assets
        .iter()
        .find(|asset| asset.code == code)
        .unwrap_or_else(|| panic!("historical asset {code} missing"))
}

pub(crate) fn migration_backups(library: &Path, prefix: &str) -> Vec<PathBuf> {
    let root = library.join("backups");
    if !root.is_dir() {
        return Vec::new();
    }
    let mut dirs: Vec<PathBuf> = fs::read_dir(&root)
        .expect("read backups")
        .flatten()
        .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(prefix))
        })
        .collect();
    dirs.sort();
    dirs
}

pub(crate) fn table_exists(db: &Connection, name: &str) -> bool {
    db.query_row(
        "SELECT COUNT(*) > 0 FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [name],
        |row| row.get::<_, i64>(0).map(|value| value > 0),
    )
    .unwrap_or(false)
}

pub(crate) fn schema_migration_version(db: &Connection) -> i64 {
    db.query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
        row.get(0)
    })
    .expect("schema version")
}

pub(crate) fn assert_manifest_hashes(target_dir: &Path, manifest_json: &str) {
    let manifest: Value = serde_json::from_str(manifest_json).expect("manifest json");
    let items = manifest["items"].as_array().expect("manifest items");
    assert!(!items.is_empty(), "manifest must contain items");
    for item in items {
        for output in item["outputs"].as_array().expect("outputs") {
            let relative = output["path"].as_str().expect("output path");
            let path = target_dir.join(relative);
            let bytes = fs::read(&path).unwrap_or_else(|error| {
                panic!("manifest output {} unreadable: {error}", path.display())
            });
            assert_eq!(
                bytes.len() as u64,
                output["size_bytes"].as_u64().expect("output size"),
                "size mismatch for {}",
                path.display()
            );
            assert_eq!(
                shiori_core::process::auth::sha256_hex(&bytes),
                output["sha256"].as_str().expect("output sha"),
                "hash mismatch for {}",
                path.display()
            );
        }
    }
}

pub(crate) fn verify_delivery(
    admin: &mut ApiClient,
    target_root: &Path,
    target_relative: &str,
    delivery_id: &str,
    expected_manifest_sha: &str,
) -> DeliveryView {
    let target = target_root.join(target_relative);
    let delivery = admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: delivery_id.to_string(),
            include_manifest: Some(true),
        })
        .expect("delivery get");
    assert_eq!(delivery.delivery.status, DeliveryStatus::Delivered);
    assert_eq!(
        delivery.delivery.manifest_sha256.as_deref(),
        Some(expected_manifest_sha)
    );
    let manifest_json = delivery.manifest_json.clone().expect("manifest json");
    assert_eq!(
        shiori_core::process::auth::sha256_hex(manifest_json.as_bytes()),
        expected_manifest_sha
    );
    assert_manifest_hashes(&target, &manifest_json);
    let manifest_file = fs::read(target.join("manifest.json")).expect("manifest file");
    assert_eq!(
        shiori_core::process::auth::sha256_hex(&manifest_file),
        expected_manifest_sha
    );
    delivery
}

pub(crate) fn read_all_audit(admin: &mut ApiClient, command: Option<&str>) -> Vec<AuditEventView> {
    let mut events = Vec::new();
    let mut after_seq = None;
    loop {
        let page = admin
            .admin_audit_read(&AuditReadParams {
                after_seq,
                limit: Some(500),
                asset_id: None,
                session_id: None,
                command: command.map(str::to_string),
                result: None,
            })
            .expect("audit read");
        let next = page.next_seq;
        let has_more = page.has_more;
        events.extend(page.events);
        if !has_more {
            return events;
        }
        after_seq = Some(next);
    }
}

pub(crate) fn export_and_verify(
    ws: &mut Workspace,
    asset_id: &str,
    version_id: Option<&str>,
    spec: ExportSpec,
    dir_name: &str,
) -> ExportJobResult {
    let target_dir = ws.tmp_path(&format!("exports/{dir_name}"));
    fs::create_dir_all(&target_dir).expect("export target");
    let submit = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: target_dir.to_string_lossy().into_owned(),
                relative_dir: Some("out".to_string()),
                spec: Some(spec),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.to_string(),
                    version_id: version_id.map(str::to_string),
                }],
            },
            None,
        )
        .expect("submit export");
    let job = wait_job(&mut ws.admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "export job: {job:?}");
    let JobResult::ExportAssets(result) = job.result.expect("export result") else {
        panic!("expected export_assets result");
    };
    assert_eq!(result.failure_count, 0);
    verify_delivery(
        &mut ws.admin,
        &target_dir,
        "out",
        &result.delivery_id,
        &result.manifest_sha256,
    );
    result
}

pub(crate) fn timed_export_spec(start_ms: u64, end_ms: u64, rate: Rational) -> ExportSpec {
    ExportSpec {
        mode: Some(ExportMode::TimedFrames),
        format: Some(ExportFormat::Png),
        selection: None,
        timed: Some(TimedSamplingSpec {
            track_id: None,
            start_ms,
            end_ms,
            sample_rate_hz: rate,
            playback_fps: None,
        }),
    }
}

pub(crate) fn frames_spec() -> ExportSpec {
    ExportSpec {
        mode: Some(ExportMode::Frames),
        format: Some(ExportFormat::Png),
        selection: Some(ExportSelection {
            scope: Some(SelectionScope::All),
            sequence: None,
            frame_keys: None,
        }),
        timed: None,
    }
}

pub(crate) fn source_files_spec() -> ExportSpec {
    ExportSpec {
        mode: Some(ExportMode::SourceFiles),
        format: None,
        selection: None,
        timed: None,
    }
}

pub(crate) fn frame_merge_structure(fps: f64) -> FrameStructureSpec {
    grid_frame_structure(
        4,
        2,
        [64, 64],
        vec!["f00", "f01", "f02", "f03", "f04", "f05", "f06"],
        fps,
        false,
        Some(vec!["f07"]),
    )
}

pub(crate) fn merge_frame_params(
    asset_id: &str,
    base_version: &str,
    expected_version: &str,
    fps: f64,
    choices: Option<Vec<FrameStructureMergeChoice>>,
) -> FrameStructureMergeParams {
    FrameStructureMergeParams {
        asset_id: asset_id.to_string(),
        base_version_id: base_version.to_string(),
        expected_version_id: expected_version.to_string(),
        frame_structure: frame_merge_structure(fps),
        choices,
        dry_run: None,
    }
}

pub(crate) fn import_plan_map(
    ws: &mut Workspace,
    items: Vec<ImportManifestItem>,
) -> HashMap<String, (String, String)> {
    let planned: Vec<String> = items.iter().map(|item| item.source.clone()).collect();
    let plan = ws.plan(items);
    assert_eq!(plan.failure_count, 0, "plan failures: {plan:?}");
    let job = ws.commit_plan(&plan);
    assert_eq!(job.status, JobStatus::Succeeded, "commit job: {job:?}");
    let JobResult::ImportCommit(commit) = job.result.expect("commit result") else {
        panic!("expected import_commit result");
    };
    assert_eq!(commit.failure_count, 0, "commit failures: {commit:?}");
    let mut map = HashMap::new();
    for (source, item) in planned.iter().zip(commit.items) {
        assert!(item.ok, "import item failed: {:?}", item.error);
        assert_eq!(&item.source, source);
        map.insert(
            source.clone(),
            (
                item.asset_id.expect("asset id"),
                item.version_id.expect("version id"),
            ),
        );
    }
    map
}
