use super::*;

pub(crate) fn cli_runner(envs: &[(&str, &str)]) -> CliRunner {
    let mut runner = for_shiori_bin(shiori_testkit::shiori_cli_bin!());
    for (key, value) in envs {
        runner = runner.env(*key, *value);
    }
    runner
}

pub(crate) fn run_raw_env(args: &[&str], envs: &[(&str, &str)]) -> Output {
    cli_runner(envs).run(args)
}

pub(crate) fn run_raw(args: &[&str]) -> Output {
    run_raw_env(args, &[])
}

pub(crate) struct Core {
    pub(crate) library: PathBuf,
    pub(crate) runtime: PathBuf,
    pub(crate) stopped: bool,
}

impl Core {
    pub(crate) fn start(base: &Path, name: &str) -> Self {
        let library = base.join(name).join("library");
        let runtime = base.join(name).join("runtime");
        let library_str = library.to_string_lossy().into_owned();
        let runtime_str = runtime.to_string_lossy().into_owned();
        let output = run_raw(&[
            "--runtime-dir",
            &runtime_str,
            "core",
            "start",
            "--library",
            &library_str,
            "--json",
        ]);
        let started = parse_json(&output);
        assert_eq!(started["started"], json!(true));
        Self {
            library,
            runtime,
            stopped: false,
        }
    }

    pub(crate) fn stop(&mut self) {
        if !self.stopped {
            let runtime = self.runtime.to_string_lossy().into_owned();
            let _ = run_raw(&["--runtime-dir", &runtime, "core", "stop", "--json"]);
            self.stopped = true;
        }
    }

    pub(crate) fn restart(&mut self) {
        self.stop();
        let library_str = self.library.to_string_lossy().into_owned();
        let runtime_str = self.runtime.to_string_lossy().into_owned();
        let output = run_raw(&[
            "--runtime-dir",
            &runtime_str,
            "core",
            "start",
            "--library",
            &library_str,
            "--json",
        ]);
        let started = parse_json(&output);
        assert_eq!(started["started"], json!(true));
        self.stopped = false;
    }

    pub(crate) fn admin(&self) -> ApiClient {
        ApiClient::connect_admin(&self.runtime).expect("admin client")
    }

    pub(crate) fn library_id(&self) -> String {
        self.admin().server_info().expect("server info").library_id
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(crate) fn hub_raw(hub_dir: &Path, args: &[&str]) -> Output {
    let mut full = vec![
        "--hub-dir",
        hub_dir.to_str().expect("hub dir utf8"),
        "--json",
        "hub",
    ];
    full.extend_from_slice(args);
    run_raw(&full)
}

pub(crate) fn hub_json(hub_dir: &Path, args: &[&str]) -> Value {
    parse_json(&hub_raw(hub_dir, args))
}

pub(crate) fn hub_env_raw(hub_dir: &Path, args: &[&str]) -> Output {
    let hub_dir = hub_dir.to_str().expect("hub dir utf8");
    cli_runner(&[("SHIORI_HUB_DIR", hub_dir)]).run(args)
}

pub(crate) fn hub_failure(hub_dir: &Path, args: &[&str]) -> String {
    let output = hub_raw(hub_dir, args);
    assert!(
        !output.status.success(),
        "expected hub command to fail: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stderr).into_owned()
}

pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc ^= *byte as u32;
        for _ in 0..8 {
            let mask = if crc & 1 != 0 { 0xEDB8_8320 } else { 0 };
            crc = (crc >> 1) ^ mask;
        }
    }
    !crc
}

pub(crate) fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for byte in data {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

pub(crate) fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + data.len());
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    out
}

pub(crate) fn make_png(seed: u8) -> Vec<u8> {
    let width = 4u32;
    let height = 4u32;
    let mut raw = Vec::new();
    for y in 0..height {
        raw.push(0);
        for x in 0..width {
            let value = (x as u8 * 17)
                .wrapping_add(y as u8 * 23)
                .wrapping_add(seed.wrapping_mul(31));
            raw.push(value);
            raw.push(value.wrapping_add(seed));
            raw.push(128);
            raw.push(255);
        }
    }
    let len = u16::try_from(raw.len()).expect("stored block fits");
    let mut zlib = vec![0x78, 0x01, 0x01];
    zlib.extend_from_slice(&len.to_le_bytes());
    zlib.extend_from_slice(&(!len).to_le_bytes());
    zlib.extend_from_slice(&raw);
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    out.extend(png_chunk(b"IHDR", &ihdr));
    out.extend(png_chunk(b"IDAT", &zlib));
    out.extend(png_chunk(b"IEND", &[]));
    out
}

pub(crate) fn write_file(root: &Path, relative: &str, bytes: &[u8]) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent dir");
    }
    fs::write(path, bytes).expect("write sample");
}

pub(crate) struct ImportedAsset {
    pub(crate) asset_id: String,
    pub(crate) version_id: String,
}

pub(crate) fn import_asset(
    core: &Core,
    root_id: &str,
    source: &str,
    title: &str,
    placement: &str,
) -> ImportedAsset {
    let mut admin = core.admin();
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.to_string()),
                upload_id: None,
                manifest: ImportManifest {
                    items: vec![ImportManifestItem {
                        source: source.to_string(),
                        files: None,
                        metadata: Some(MetadataFields {
                            title: Some(title.to_string()),
                            tags: vec!["hub-test".to_string()],
                            ..MetadataFields::default()
                        }),
                        placement: Some(Placement {
                            path: placement.to_string(),
                        }),
                        frame_structure: None,
                    }],
                },
                preview_options: None,
            },
            None,
        )
        .expect("plan import");
    assert_eq!(plan.failure_count, 0, "{plan:?}");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit import");
    let deadline = Instant::now() + Duration::from_secs(10);
    let job = loop {
        let job = admin
            .jobs_get(&GetJobParams {
                job_id: commit.job_id.clone(),
            })
            .expect("job get");
        if job.status.is_terminal() {
            break job;
        }
        if Instant::now() >= deadline {
            panic!("import job did not finish: {job:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let JobResult::ImportCommit(result) = job.result.expect("job result") else {
        panic!("expected import_commit result");
    };
    let item = result.items.first().expect("import item");
    ImportedAsset {
        asset_id: item.asset_id.clone().expect("asset id"),
        version_id: item.version_id.clone().expect("version id"),
    }
}

pub(crate) fn add_root(core: &Core, root_path: &Path) -> String {
    let mut admin = core.admin();
    admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: root_path.to_string_lossy().into_owned(),
                label: Some("phase6-1".to_string()),
            },
            None,
        )
        .expect("add import root")
        .root
        .root_id
}

pub(crate) fn wait_search(core: &Core, query: &str, minimum: usize) -> Vec<SearchCard> {
    let mut admin = core.admin();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let result = admin
            .assets_search(&SearchParams {
                query: Some(query.to_string()),
                limit: Some(50),
                ..SearchParams::default()
            })
            .expect("search");
        if result.items.len() >= minimum {
            shiori_testkit::wait::wait_index_settled(&mut admin);
            return result.items;
        }
        if Instant::now() >= deadline {
            panic!("search `{query}` did not reach {minimum} items: {result:?}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub(crate) fn add_library(hub: &Path, alias: &str, core: &Core, weight: Option<f64>) {
    let library = core.library.to_string_lossy().into_owned();
    let runtime = core.runtime.to_string_lossy().into_owned();
    let mut args = vec![
        "library",
        "add",
        "--alias",
        alias,
        "--library",
        &library,
        "--runtime-dir",
        &runtime,
    ];
    let weight_text;
    if let Some(weight) = weight {
        weight_text = weight.to_string();
        args.push("--weight");
        args.push(&weight_text);
    }
    let result = hub_json(hub, &args);
    assert_eq!(result["library"]["alias"], json!(alias));
}

pub(crate) fn find_card<'a>(items: &'a [Value], library: &str, title: &str) -> &'a Value {
    items
        .iter()
        .find(|item| item["library_alias"] == json!(library) && item["title"] == json!(title))
        .unwrap_or_else(|| panic!("card {library}/{title} not found in {items:?}"))
}

pub(crate) fn edit_hub_transfer(
    hub_dir: &Path,
    transfer_id: &str,
    edit: impl FnOnce(&mut serde_json::Map<String, Value>),
) {
    let path = hub_dir.join("hub.json");
    let mut state: Value =
        serde_json::from_slice(&fs::read(&path).expect("read hub state")).expect("parse hub state");
    let record = state["transfers"]
        .as_array_mut()
        .expect("transfers")
        .iter_mut()
        .find(|record| record["transfer_id"] == json!(transfer_id))
        .expect("transfer record");
    edit(record.as_object_mut().expect("record object"));
    fs::write(
        &path,
        serde_json::to_vec_pretty(&state).expect("encode hub state"),
    )
    .expect("write hub state");
}

pub(crate) fn edit_hub_library(
    hub_dir: &Path,
    alias: &str,
    edit: impl FnOnce(&mut serde_json::Map<String, Value>),
) {
    let path = hub_dir.join("hub.json");
    let mut state: Value =
        serde_json::from_slice(&fs::read(&path).expect("read hub state")).expect("parse hub state");
    let library = state["libraries"]
        .as_array_mut()
        .expect("libraries")
        .iter_mut()
        .find(|library| library["alias"] == json!(alias))
        .expect("library record");
    edit(library.as_object_mut().expect("library object"));
    fs::write(
        &path,
        serde_json::to_vec_pretty(&state).expect("encode hub state"),
    )
    .expect("write hub state");
}

pub(crate) fn delete_transfer_receipt(core: &mut Core, transfer_id: &str) {
    core.stop();
    {
        let db = rusqlite::Connection::open(core.library.join("catalog.db"))
            .expect("open catalog for receipt delete");
        db.execute(
            "DELETE FROM transfer_receipts WHERE transfer_id = ?1",
            rusqlite::params![transfer_id],
        )
        .expect("delete transfer receipt");
    }
    core.restart();
}

pub(crate) fn deny_asset_rule(source: &Core, asset_id: &str) -> (String, u64) {
    let result = source
        .admin()
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "shiori-hub".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_id.to_string()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("set deny access rule");
    (result.rule.rule_id, result.rule.revision)
}

pub(crate) fn delete_access_rule(source: &Core, rule_id: &str, revision: u64) {
    source
        .admin()
        .admin_access_rule_delete(
            &AccessRuleDeleteParams {
                rule_id: rule_id.to_string(),
                expected_revision: Some(revision),
            },
            None,
        )
        .expect("delete access rule");
}
