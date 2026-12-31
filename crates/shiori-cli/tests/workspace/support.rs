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
    stopped: bool,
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

pub(crate) fn hub_raw_env(hub_dir: &Path, tenant: &str, args: &[&str]) -> Output {
    let mut full = vec![
        "--hub-dir",
        hub_dir.to_str().expect("hub dir utf8"),
        "--tenant",
        tenant,
        "--json",
        "hub",
    ];
    full.extend_from_slice(args);
    run_raw(&full)
}

pub(crate) fn hub_json_env(hub_dir: &Path, tenant: &str, args: &[&str]) -> Value {
    parse_json(&hub_raw_env(hub_dir, tenant, args))
}

pub(crate) fn workspace_raw_args(
    hub_dir: &Path,
    tenant: &str,
    json: bool,
    args: &[&str],
) -> Output {
    let mut full = vec![
        "--hub-dir",
        hub_dir.to_str().expect("hub dir utf8"),
        "--tenant",
        tenant,
    ];
    if json {
        full.push("--json");
    }
    full.push("workspace");
    full.extend_from_slice(args);
    run_raw(&full)
}

pub(crate) fn workspace_json_env(hub_dir: &Path, tenant: &str, args: &[&str]) -> Value {
    parse_json(&workspace_raw_args(hub_dir, tenant, true, args))
}

pub(crate) fn workspace_json(hub_dir: &Path, args: &[&str]) -> Value {
    workspace_json_env(hub_dir, "default", args)
}

pub(crate) fn workspace_failed_output(hub_dir: &Path, tenant: &str, args: &[&str]) -> Output {
    let output = workspace_raw_args(hub_dir, tenant, true, args);
    assert!(
        !output.status.success(),
        "expected workspace command to fail: args={args:?} stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

pub(crate) fn add_library(hub: &Path, tenant: &str, alias: &str, core: &Core) {
    let library = core.library.to_string_lossy().into_owned();
    let runtime = core.runtime.to_string_lossy().into_owned();
    let result = hub_json_env(
        hub,
        tenant,
        &[
            "library",
            "add",
            "--alias",
            alias,
            "--library",
            &library,
            "--runtime-dir",
            &runtime,
        ],
    );
    assert_eq!(result["library"]["alias"], json!(alias));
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

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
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

pub(crate) fn add_root(core: &Core, root_path: &Path) -> String {
    core.admin()
        .admin_import_root_add(
            &AddImportRootParams {
                path: root_path.to_string_lossy().into_owned(),
                label: Some("workspace-tests".to_string()),
            },
            None,
        )
        .expect("add import root")
        .root
        .root_id
}

pub(crate) fn import_asset(
    core: &Core,
    root_id: &str,
    source: &str,
    title: &str,
    placement: &str,
) -> String {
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
                            tags: vec!["workspace-test".to_string()],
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
    let job = wait_job_terminal(&mut admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let JobResult::ImportCommit(result) = job.result.expect("job result") else {
        panic!("expected import_commit result");
    };
    result
        .items
        .first()
        .and_then(|item| item.asset_id.clone())
        .expect("asset id")
}

pub(crate) fn wait_search(core: &Core, query: &str, minimum: usize) -> Vec<SearchCard> {
    let mut admin = core.admin();
    wait_until(
        &format!("search `{query}` reaches {minimum} items"),
        job_timeout(),
        || {
            let result = admin
                .assets_search(&SearchParams {
                    query: Some(query.to_string()),
                    limit: Some(50),
                    ..SearchParams::default()
                })
                .expect("search");
            (result.items.len() >= minimum).then_some(result.items)
        },
    )
}

/// Waits until background derived jobs stop bumping the index generation.
pub(crate) fn wait_index_settled(core: &Core) {
    let mut admin = core.admin();
    shiori_testkit::wait::wait_index_settled(&mut admin);
}
