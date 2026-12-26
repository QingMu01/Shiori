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
    pub(crate) data_address: Option<String>,
    pub(crate) admin_address: Option<String>,
    pub(crate) token: String,
}

impl Core {
    pub(crate) fn start(base: &Path, name: &str, tcp: bool) -> Self {
        Self::start_at(base, name, None, None, tcp)
    }

    pub(crate) fn start_with_env(base: &Path, name: &str, envs: &[(&str, &str)]) -> Self {
        let library = base.join(name).join("library");
        let runtime = base.join(name).join("runtime");
        let library_str = library.to_string_lossy().into_owned();
        let runtime_str = runtime.to_string_lossy().into_owned();
        let args = [
            "--runtime-dir",
            &runtime_str,
            "core",
            "start",
            "--library",
            &library_str,
            "--json",
        ];
        let started = parse_json(&run_raw_env(&args, envs));
        assert_eq!(started["started"], json!(true), "{started}");
        let token = fs::read_to_string(runtime.join("admin.token"))
            .expect("read admin token")
            .trim()
            .to_string();
        Self {
            library,
            runtime,
            stopped: false,
            data_address: started
                .get("data_listen")
                .and_then(Value::as_str)
                .map(str::to_string),
            admin_address: started
                .get("admin_listen")
                .and_then(Value::as_str)
                .map(str::to_string),
            token,
        }
    }

    pub(crate) fn start_at(
        base: &Path,
        name: &str,
        data_address: Option<&str>,
        admin_address: Option<&str>,
        tcp: bool,
    ) -> Self {
        let library = base.join(name).join("library");
        let runtime = base.join(name).join("runtime");
        let library_str = library.to_string_lossy().into_owned();
        let runtime_str = runtime.to_string_lossy().into_owned();
        let mut args: Vec<String> = vec![
            "--runtime-dir".to_string(),
            runtime_str.clone(),
            "core".to_string(),
            "start".to_string(),
            "--library".to_string(),
            library_str.clone(),
            "--json".to_string(),
        ];
        if let Some(addr) = data_address {
            args.push("--data-listen".to_string());
            args.push(addr.to_string());
        } else if tcp {
            args.push("--data-listen".to_string());
            args.push("127.0.0.1:0".to_string());
        }
        if let Some(addr) = admin_address {
            args.push("--admin-listen".to_string());
            args.push(addr.to_string());
        } else if tcp {
            args.push("--admin-listen".to_string());
            args.push("127.0.0.1:0".to_string());
        }
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let started = parse_json(&run_raw(&arg_refs));
        assert_eq!(started["started"], json!(true), "{started}");
        let data_address = started
            .get("data_listen")
            .and_then(Value::as_str)
            .map(str::to_string);
        let admin_address = started
            .get("admin_listen")
            .and_then(Value::as_str)
            .map(str::to_string);
        let token = fs::read_to_string(runtime.join("admin.token"))
            .expect("read admin token")
            .trim()
            .to_string();
        Self {
            library,
            runtime,
            stopped: false,
            data_address,
            admin_address,
            token,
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

    pub(crate) fn mark_stopped(&mut self) {
        self.stopped = true;
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(crate) fn hub_raw_env(
    hub_dir: &Path,
    tenant: &str,
    args: &[&str],
    envs: &[(&str, &str)],
) -> Output {
    let mut full = vec![
        "--hub-dir",
        hub_dir.to_str().expect("hub dir utf8"),
        "--tenant",
        tenant,
        "--json",
        "hub",
    ];
    full.extend_from_slice(args);
    run_raw_env(&full, envs)
}

pub(crate) fn hub_json_env(
    hub_dir: &Path,
    tenant: &str,
    args: &[&str],
    envs: &[(&str, &str)],
) -> Value {
    parse_json(&hub_raw_env(hub_dir, tenant, args, envs))
}

pub(crate) fn hub_json(hub_dir: &Path, tenant: &str, args: &[&str]) -> Value {
    hub_json_env(hub_dir, tenant, args, &[])
}

pub(crate) fn hub_failure_env(
    hub_dir: &Path,
    tenant: &str,
    args: &[&str],
    envs: &[(&str, &str)],
) -> String {
    let output = hub_raw_env(hub_dir, tenant, args, envs);
    assert!(
        !output.status.success(),
        "expected hub command to fail: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stderr).into_owned()
}

pub(crate) fn hub_failure(hub_dir: &Path, tenant: &str, args: &[&str]) -> String {
    hub_failure_env(hub_dir, tenant, args, &[])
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

#[allow(dead_code)]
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
                            tags: vec!["tenant-test".to_string()],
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
    core.admin()
        .admin_import_root_add(
            &AddImportRootParams {
                path: root_path.to_string_lossy().into_owned(),
                label: Some("phase6-2".to_string()),
            },
            None,
        )
        .expect("add import root")
        .root
        .root_id
}

pub(crate) fn wait_search(core: &Core, query: &str, minimum: usize) {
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
            return;
        }
        if Instant::now() >= deadline {
            panic!("search `{query}` did not reach {minimum} items: {result:?}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn add_tcp_library(
    hub_dir: &Path,
    tenant: &str,
    alias: &str,
    core: &Core,
    envs: &[(&str, &str)],
    token_env: Option<&str>,
    token_file: Option<&Path>,
    explicit_addresses: bool,
) -> Value {
    let library = core.library.to_string_lossy().into_owned();
    let runtime = core.runtime.to_string_lossy().into_owned();
    let mut args: Vec<String> = vec![
        "library".to_string(),
        "add".to_string(),
        "--alias".to_string(),
        alias.to_string(),
        "--library".to_string(),
        library,
        "--runtime-dir".to_string(),
        runtime,
    ];
    if explicit_addresses {
        args.push("--data-address".to_string());
        args.push(core.data_address.clone().expect("data address"));
        args.push("--admin-address".to_string());
        args.push(core.admin_address.clone().expect("admin address"));
    }
    if let Some(env_name) = token_env {
        args.push("--admin-token-env".to_string());
        args.push(env_name.to_string());
    }
    if let Some(path) = token_file {
        args.push("--admin-token-file".to_string());
        args.push(path.to_string_lossy().into_owned());
    }
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    hub_json_env(hub_dir, tenant, &refs, envs)
}

pub(crate) fn start_existing_core(library: &Path, runtime: &Path) -> Core {
    let library_str = library.to_string_lossy().into_owned();
    let runtime_str = runtime.to_string_lossy().into_owned();
    let args = [
        "--runtime-dir",
        &runtime_str,
        "core",
        "start",
        "--library",
        &library_str,
        "--data-listen",
        "127.0.0.1:0",
        "--admin-listen",
        "127.0.0.1:0",
        "--json",
    ];
    let started = parse_json(&run_raw(&args));
    assert_eq!(started["started"], json!(true), "{started}");
    let token = fs::read_to_string(runtime.join("admin.token"))
        .expect("read admin token")
        .trim()
        .to_string();
    Core {
        library: library.to_path_buf(),
        runtime: runtime.to_path_buf(),
        stopped: false,
        data_address: started["data_listen"].as_str().map(str::to_string),
        admin_address: started["admin_listen"].as_str().map(str::to_string),
        token,
    }
}

pub(crate) fn run_in_dir_env(cwd: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    cli_runner(envs).cwd(cwd).run(args)
}

pub(crate) fn tenant_entry<'a>(list: &'a Value, tenant: &str) -> &'a Value {
    list["tenants"]
        .as_array()
        .expect("tenants")
        .iter()
        .find(|item| item["tenant_id"] == json!(tenant))
        .unwrap_or_else(|| panic!("tenant {tenant} missing in {list}"))
}

pub(crate) fn is_rfc3339_like(text: &str) -> bool {
    text.len() >= 20 && text.contains('T') && text.ends_with('Z')
}

pub(crate) fn search_service_raw(core: &Core, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let runtime = core.runtime.to_string_lossy().into_owned();
    let mut full: Vec<String> = vec![
        "--runtime-dir".to_string(),
        runtime,
        "search-service".to_string(),
    ];
    full.extend(args.iter().map(|arg| arg.to_string()));
    let refs: Vec<&str> = full.iter().map(String::as_str).collect();
    run_raw_env(&refs, envs)
}

pub(crate) fn cli_search(core: &Core, query: &str) -> Value {
    let runtime = core.runtime.to_string_lossy().into_owned();
    let output = run_raw(&[
        "--runtime-dir",
        &runtime,
        "--json",
        "search",
        query,
        "--limit",
        "10",
    ]);
    parse_json(&output)
}
