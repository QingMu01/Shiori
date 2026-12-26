//! Phase 6.2A/B CLI + hub end-to-end tests: tenant ownership, tenant-scoped
//! search/routing/transfers, quotas, remote TCP transport, host failover and
//! the independent read-only search service.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shiori_api::*;

fn shiori_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_shiori"))
}

fn core_bin() -> PathBuf {
    let shiori = shiori_bin();
    let parent = shiori.parent().expect("shiori binary parent");
    let candidate = parent.join(if cfg!(windows) {
        "shiori-core.exe"
    } else {
        "shiori-core"
    });
    assert!(
        candidate.is_file(),
        "shiori-core not found at {}",
        candidate.display()
    );
    candidate
}

fn run_raw_env(args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(shiori_bin());
    command.args(args).env("SHIORI_CORE_BIN", core_bin());
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().expect("run shiori")
}

fn run_raw(args: &[&str]) -> Output {
    run_raw_env(args, &[])
}

fn parse_json(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "command failed: status={} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "invalid JSON output ({error}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

struct Core {
    library: PathBuf,
    runtime: PathBuf,
    stopped: bool,
    data_address: Option<String>,
    admin_address: Option<String>,
    token: String,
}

impl Core {
    fn start(base: &Path, name: &str, tcp: bool) -> Self {
        Self::start_at(base, name, None, None, tcp)
    }

    fn start_with_env(base: &Path, name: &str, envs: &[(&str, &str)]) -> Self {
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

    fn start_at(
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

    fn stop(&mut self) {
        if !self.stopped {
            let runtime = self.runtime.to_string_lossy().into_owned();
            let _ = run_raw(&["--runtime-dir", &runtime, "core", "stop", "--json"]);
            self.stopped = true;
        }
    }

    fn admin(&self) -> ApiClient {
        ApiClient::connect_admin(&self.runtime).expect("admin client")
    }

    fn library_id(&self) -> String {
        self.admin().server_info().expect("server info").library_id
    }

    fn mark_stopped(&mut self) {
        self.stopped = true;
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        self.stop();
    }
}

fn hub_raw_env(hub_dir: &Path, tenant: &str, args: &[&str], envs: &[(&str, &str)]) -> Output {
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

fn hub_json_env(hub_dir: &Path, tenant: &str, args: &[&str], envs: &[(&str, &str)]) -> Value {
    parse_json(&hub_raw_env(hub_dir, tenant, args, envs))
}

fn hub_json(hub_dir: &Path, tenant: &str, args: &[&str]) -> Value {
    hub_json_env(hub_dir, tenant, args, &[])
}

fn hub_failure_env(hub_dir: &Path, tenant: &str, args: &[&str], envs: &[(&str, &str)]) -> String {
    let output = hub_raw_env(hub_dir, tenant, args, envs);
    assert!(
        !output.status.success(),
        "expected hub command to fail: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn hub_failure(hub_dir: &Path, tenant: &str, args: &[&str]) -> String {
    hub_failure_env(hub_dir, tenant, args, &[])
}

fn crc32(data: &[u8]) -> u32 {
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

fn adler32(data: &[u8]) -> u32 {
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

fn make_png(seed: u8) -> Vec<u8> {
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

fn write_file(root: &Path, relative: &str, bytes: &[u8]) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent dir");
    }
    fs::write(path, bytes).expect("write sample");
}

#[allow(dead_code)]
struct ImportedAsset {
    asset_id: String,
    version_id: String,
}

fn import_asset(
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

fn add_root(core: &Core, root_path: &Path) -> String {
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

fn wait_search(core: &Core, query: &str, minimum: usize) {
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
fn add_tcp_library(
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

fn start_existing_core(library: &Path, runtime: &Path) -> Core {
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

fn run_in_dir_env(cwd: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(shiori_bin());
    command
        .current_dir(cwd)
        .args(args)
        .env("SHIORI_CORE_BIN", core_bin());
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().expect("run shiori")
}

fn tenant_entry<'a>(list: &'a Value, tenant: &str) -> &'a Value {
    list["tenants"]
        .as_array()
        .expect("tenants")
        .iter()
        .find(|item| item["tenant_id"] == json!(tenant))
        .unwrap_or_else(|| panic!("tenant {tenant} missing in {list}"))
}

fn is_rfc3339_like(text: &str) -> bool {
    text.len() >= 20 && text.contains('T') && text.ends_with('Z')
}

#[test]
fn tenant_isolation_quota_tcp_transport_and_tenant_management() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut alpha = Core::start(tmp.path(), "alpha", true);
    let mut second = Core::start(tmp.path(), "second", true);
    let mut beta = Core::start(tmp.path(), "beta", true);
    let alpha_token_env = "SHIORI_HUB_TEST_ALPHA_TOKEN";
    let beta_token_file = tmp.path().join("beta-admin.token");
    fs::write(&beta_token_file, format!("{}\n", beta.token)).expect("write beta token file");
    let alpha_token = alpha.token.clone();
    let alpha_envs = [(alpha_token_env, alpha_token.as_str())];
    let beta_envs: [(&str, &str); 0] = [];

    // Fresh Cores have no tenant binding yet.
    assert_eq!(
        alpha
            .admin()
            .admin_tenant_get()
            .expect("alpha tenant")
            .tenant_id,
        None
    );

    // Register alpha library over explicit TCP addresses with an env token.
    let added_alpha = add_tcp_library(
        &hub_dir,
        "alpha",
        "main",
        &alpha,
        &alpha_envs,
        Some(alpha_token_env),
        None,
        true,
    );
    assert_eq!(added_alpha["library"]["tenant_id"], json!("alpha"));
    assert_eq!(
        alpha
            .admin()
            .admin_tenant_get()
            .expect("bound alpha tenant")
            .tenant_id
            .as_deref(),
        Some("alpha")
    );

    // Same Core cannot be bound to a different tenant.
    let mismatch = hub_failure_env(
        &hub_dir,
        "beta",
        &[
            "library",
            "add",
            "--alias",
            "main",
            "--library",
            &alpha.library.to_string_lossy(),
            "--runtime-dir",
            &alpha.runtime.to_string_lossy(),
            "--admin-address",
            alpha.admin_address.as_deref().unwrap(),
        ],
        &alpha_envs,
    );
    assert!(mismatch.contains("tenant_mismatch"), "{mismatch}");
    let beta_list_before = hub_json(&hub_dir, "beta", &["library", "list"]);
    assert_eq!(beta_list_before["libraries"].as_array().unwrap().len(), 0);

    // Hub direct connections reject non-loopback addresses without opt-in.
    let non_loopback = hub_failure_env(
        &hub_dir,
        "alpha",
        &[
            "library",
            "add",
            "--alias",
            "remote",
            "--library",
            &alpha.library.to_string_lossy(),
            "--runtime-dir",
            &alpha.runtime.to_string_lossy(),
            "--data-address",
            "0.0.0.0:41000",
            "--admin-address",
            "127.0.0.1:41001",
        ],
        &alpha_envs,
    );
    assert!(
        non_loopback.contains("remote_address_not_allowed"),
        "{non_loopback}"
    );
    assert!(!non_loopback.contains(&alpha_token));
    // With the explicit remote-connect opt-in the address passes validation
    // and fails only because nothing is listening there.
    let non_loopback_allowed = hub_failure_env(
        &hub_dir,
        "alpha",
        &[
            "library",
            "add",
            "--alias",
            "remote",
            "--library",
            &alpha.library.to_string_lossy(),
            "--runtime-dir",
            &alpha.runtime.to_string_lossy(),
            "--data-address",
            "0.0.0.0:41000",
            "--admin-address",
            "127.0.0.1:41001",
        ],
        &[
            (alpha_token_env, alpha_token.as_str()),
            ("SHIORI_ALLOW_REMOTE_HUB_CONNECT", "1"),
        ],
    );
    assert!(
        !non_loopback_allowed.contains("remote_address_not_allowed"),
        "{non_loopback_allowed}"
    );
    assert!(
        non_loopback_allowed.contains("library_offline"),
        "{non_loopback_allowed}"
    );

    // Second alpha library and beta library (same alias across tenants).
    let added_second = add_tcp_library(
        &hub_dir,
        "alpha",
        "second",
        &second,
        &alpha_envs,
        None,
        None,
        true,
    );
    assert_eq!(added_second["library"]["tenant_id"], json!("alpha"));
    // Beta relies on runtime TCP descriptors plus an explicit token file.
    let added_beta = add_tcp_library(
        &hub_dir,
        "beta",
        "main",
        &beta,
        &beta_envs,
        None,
        Some(&beta_token_file),
        false,
    );
    assert_eq!(added_beta["library"]["tenant_id"], json!("beta"));
    assert_eq!(
        beta.admin()
            .admin_tenant_get()
            .expect("bound beta")
            .tenant_id
            .as_deref(),
        Some("beta")
    );
    // While alpha reuses the same explicit addresses (from its env token).
    let alpha_list = hub_json_env(&hub_dir, "alpha", &["library", "list"], &alpha_envs);
    assert_eq!(alpha_list["libraries"].as_array().unwrap().len(), 2);
    let beta_list = hub_json(&hub_dir, "beta", &["library", "list"]);
    assert_eq!(beta_list["libraries"].as_array().unwrap().len(), 1);
    assert_eq!(beta_list["libraries"][0]["alias"], json!("main"));
    assert_ne!(
        beta_list["libraries"][0]["library_id"],
        alpha_list["libraries"][0]["library_id"]
    );

    // Secrets never enter hub state or add JSON output.
    let state_text = fs::read_to_string(hub_dir.join("hub.json")).expect("hub state");
    assert!(
        !state_text.contains(&alpha.token),
        "alpha token leaked into state"
    );
    assert!(
        !state_text.contains(&beta.token),
        "beta token leaked into state"
    );
    assert!(!added_alpha.to_string().contains(&alpha.token));
    assert!(!added_beta.to_string().contains(&beta.token));
    let parsed_state: Value = serde_json::from_str(&state_text).expect("state json");
    let audits = parsed_state["audit"].as_array().expect("audit");
    assert!(audits.iter().any(|entry| {
        entry["op"] == json!("library.add") && entry["tenant_id"] == json!("alpha")
    }));
    assert!(audits.iter().any(|entry| {
        entry["op"] == json!("library.add") && entry["tenant_id"] == json!("beta")
    }));
    for entry in audits {
        assert!(
            entry.get("tenant_id").is_some(),
            "audit missing tenant: {entry}"
        );
    }

    // Populate same-name assets in both tenants plus tenant-only assets.
    let alpha_root = tmp.path().join("alpha-root");
    let beta_root = tmp.path().join("beta-root");
    let second_root = tmp.path().join("second-root");
    fs::create_dir_all(&alpha_root).unwrap();
    fs::create_dir_all(&beta_root).unwrap();
    fs::create_dir_all(&second_root).unwrap();
    let alpha_root_id = add_root(&alpha, &alpha_root);
    let beta_root_id = add_root(&beta, &beta_root);
    write_file(&alpha_root, "shared.png", &make_png(1));
    write_file(&beta_root, "shared.png", &make_png(1));
    write_file(&alpha_root, "alpha_only.png", &make_png(11));
    write_file(&beta_root, "beta_only.png", &make_png(12));
    let shared_a = import_asset(
        &alpha,
        &alpha_root_id,
        "shared.png",
        "Shared Sample",
        "/shared/a",
    );
    let shared_b = import_asset(
        &beta,
        &beta_root_id,
        "shared.png",
        "Shared Sample",
        "/shared/b",
    );
    let alpha_only = import_asset(
        &alpha,
        &alpha_root_id,
        "alpha_only.png",
        "Zebra",
        "/alpha/only",
    );
    import_asset(&beta, &beta_root_id, "beta_only.png", "Yak", "/beta/only");
    wait_search(&alpha, "Shared Sample", 1);
    wait_search(&beta, "Shared Sample", 1);

    // Same search task yields each tenant's own consistent result and never
    // fans out across tenants (beta only has its main library; alpha has two
    // libraries but the second has no match).
    let alpha_search = hub_json_env(&hub_dir, "alpha", &["search", "Shared Sample"], &alpha_envs);
    let beta_search = hub_json(&hub_dir, "beta", &["search", "Shared Sample"]);
    assert_eq!(alpha_search["items"].as_array().unwrap().len(), 1);
    assert_eq!(beta_search["items"].as_array().unwrap().len(), 1);
    assert_eq!(alpha_search["items"][0]["title"], json!("Shared Sample"));
    assert_eq!(beta_search["items"][0]["title"], json!("Shared Sample"));
    assert_eq!(alpha_search["items"][0]["library_alias"], json!("main"));
    assert_eq!(beta_search["items"][0]["library_alias"], json!("main"));
    assert_eq!(
        alpha_search["items"][0]["library_id"],
        json!(alpha.library_id())
    );
    assert_eq!(
        beta_search["items"][0]["library_id"],
        json!(beta.library_id())
    );
    assert_ne!(
        alpha_search["items"][0]["asset_id"],
        beta_search["items"][0]["asset_id"]
    );
    assert_eq!(alpha_search["coverage"]["requested"], json!(2));
    assert_eq!(beta_search["coverage"]["requested"], json!(1));
    assert_eq!(
        hub_json_env(&hub_dir, "alpha", &["search", "Yak"], &alpha_envs)["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        hub_json(&hub_dir, "beta", &["search", "Zebra"])["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    let cross_library = hub_failure_env(
        &hub_dir,
        "beta",
        &["search", "Shared", "--library", "second"],
        &beta_envs,
    );
    assert!(cross_library.contains("out_of_scope"), "{cross_library}");

    // Remote TCP routing: asset/preview/content reads through the hub.
    let asset_get = hub_json_env(
        &hub_dir,
        "alpha",
        &[
            "asset",
            "get",
            "--library",
            "main",
            "--asset-id",
            &shared_a.asset_id,
        ],
        &alpha_envs,
    );
    assert_eq!(asset_get["library_alias"], json!("main"));
    assert_eq!(asset_get["library_id"], json!(alpha.library_id()));
    assert_eq!(
        asset_get["items"][0]["asset"]["asset_id"],
        json!(shared_a.asset_id)
    );
    let preview = hub_json_env(
        &hub_dir,
        "alpha",
        &[
            "preview",
            "get",
            "--library",
            "main",
            "--asset-id",
            &shared_a.asset_id,
            "--kind",
            "contact_sheet",
        ],
        &alpha_envs,
    );
    let preview_id = preview["preview_id"]
        .as_str()
        .expect("preview id")
        .to_string();
    let preview_read = hub_json_env(
        &hub_dir,
        "alpha",
        &[
            "preview",
            "read",
            "--library",
            "main",
            "--preview-id",
            &preview_id,
        ],
        &alpha_envs,
    );
    assert!(preview_read["byte_length"].as_u64().unwrap() > 0);
    let content_read = hub_json_env(
        &hub_dir,
        "alpha",
        &[
            "content",
            "read",
            "--library",
            "main",
            "--asset-id",
            &shared_a.asset_id,
        ],
        &alpha_envs,
    );
    assert_eq!(content_read["library_id"], json!(alpha.library_id()));
    assert!(content_read["bytes_returned"].as_u64().unwrap() > 0);
    // Beta via descriptor + token file.
    let beta_content = hub_json(
        &hub_dir,
        "beta",
        &[
            "content",
            "read",
            "--library",
            "main",
            "--asset-id",
            &shared_b.asset_id,
        ],
    );
    assert_eq!(beta_content["library_id"], json!(beta.library_id()));
    assert!(beta_content["bytes_returned"].as_u64().unwrap() > 0);
    // Alpha cannot route to beta's asset under its own main library.
    let alpha_missing_beta = hub_failure_env(
        &hub_dir,
        "alpha",
        &[
            "asset",
            "get",
            "--library",
            "main",
            "--asset-id",
            &shared_b.asset_id,
        ],
        &alpha_envs,
    );
    assert!(
        alpha_missing_beta.contains("not_found"),
        "{alpha_missing_beta}"
    );

    // Tenant management: get/list/quota validation and max_libraries.
    let tenant_get = hub_json_env(&hub_dir, "alpha", &["tenant", "get"], &alpha_envs);
    assert_eq!(tenant_get["tenant_id"], json!("alpha"));
    assert_eq!(tenant_get["libraries"], json!(2));
    let all_tenants = hub_json_env(&hub_dir, "alpha", &["tenant", "list", "--all"], &alpha_envs);
    tenant_entry(&all_tenants, "alpha");
    tenant_entry(&all_tenants, "beta");
    let own_tenants = hub_json_env(&hub_dir, "alpha", &["tenant", "list"], &alpha_envs);
    assert_eq!(own_tenants["tenants"].as_array().unwrap().len(), 1);
    assert_eq!(own_tenants["tenants"][0]["tenant_id"], json!("alpha"));
    let bad_quota = hub_failure_env(
        &hub_dir,
        "alpha",
        &["tenant", "set-quota", "--max-libraries", "0"],
        &alpha_envs,
    );
    assert!(bad_quota.contains("out_of_range"), "{bad_quota}");
    let quota_set = hub_json_env(
        &hub_dir,
        "alpha",
        &[
            "tenant",
            "set-quota",
            "--max-libraries",
            "2",
            "--max-transfer-bytes",
            "10000000",
        ],
        &alpha_envs,
    );
    assert_eq!(quota_set["quota"]["max_libraries"], json!(2));
    assert_eq!(quota_set["quota"]["max_transfer_bytes"], json!(10000000));
    let quota_hit = hub_failure_env(
        &hub_dir,
        "alpha",
        &[
            "library",
            "add",
            "--alias",
            "overflow",
            "--library",
            &beta.library.to_string_lossy(),
            "--runtime-dir",
            &beta.runtime.to_string_lossy(),
        ],
        &alpha_envs,
    );
    assert!(quota_hit.contains("quota_exceeded"), "{quota_hit}");
    assert!(quota_hit.contains("max_libraries"), "{quota_hit}");
    let alpha_after_quota = hub_json_env(&hub_dir, "alpha", &["library", "list"], &alpha_envs);
    assert_eq!(alpha_after_quota["libraries"].as_array().unwrap().len(), 2);
    let beta_after_quota = hub_json(&hub_dir, "beta", &["library", "list"]);
    assert_eq!(beta_after_quota["libraries"].as_array().unwrap().len(), 1);

    // Cross-tenant transfer rejected.
    let cross_transfer = hub_failure_env(
        &hub_dir,
        "beta",
        &[
            "transfer",
            "plan",
            "--source",
            "main",
            "--target",
            "second",
            "--asset-id",
            &shared_b.asset_id,
        ],
        &beta_envs,
    );
    assert!(cross_transfer.contains("out_of_scope"), "{cross_transfer}");

    // Transfer quota: plan and commit are blocked above max_transfer_bytes.
    let transfer_plan = hub_json_env(
        &hub_dir,
        "alpha",
        &[
            "transfer",
            "plan",
            "--source",
            "main",
            "--target",
            "second",
            "--asset-id",
            &alpha_only.asset_id,
        ],
        &alpha_envs,
    );
    let transfer_id = transfer_plan["transfer_id"]
        .as_str()
        .expect("transfer id")
        .to_string();
    assert_eq!(transfer_plan["ready"], json!(true), "{transfer_plan}");
    hub_json_env(
        &hub_dir,
        "alpha",
        &[
            "tenant",
            "set-quota",
            "--max-libraries",
            "2",
            "--max-transfer-bytes",
            "1",
        ],
        &alpha_envs,
    );
    let commit_blocked = hub_failure_env(
        &hub_dir,
        "alpha",
        &["transfer", "commit", "--transfer-id", &transfer_id],
        &alpha_envs,
    );
    assert!(
        commit_blocked.contains("quota_exceeded"),
        "{commit_blocked}"
    );
    assert!(
        commit_blocked.contains("max_transfer_bytes"),
        "{commit_blocked}"
    );
    let plan_blocked = hub_failure_env(
        &hub_dir,
        "alpha",
        &[
            "transfer",
            "plan",
            "--source",
            "main",
            "--target",
            "second",
            "--asset-id",
            &alpha_only.asset_id,
        ],
        &alpha_envs,
    );
    assert!(plan_blocked.contains("quota_exceeded"), "{plan_blocked}");

    // Clearing the quota allows the commit to complete.
    hub_json_env(
        &hub_dir,
        "alpha",
        &["tenant", "set-quota", "--clear"],
        &alpha_envs,
    );
    let committed = hub_json_env(
        &hub_dir,
        "alpha",
        &["transfer", "commit", "--transfer-id", &transfer_id],
        &alpha_envs,
    );
    assert_eq!(committed["state"], json!("completed"), "{committed}");
    let tenant_get_cleared = hub_json_env(&hub_dir, "alpha", &["tenant", "get"], &alpha_envs);
    assert!(tenant_get_cleared["quota"].get("max_libraries").is_none());
    // Beta cannot observe alpha's transfer record.
    let hidden_transfer = hub_failure(
        &hub_dir,
        "beta",
        &["transfer", "status", "--transfer-id", &transfer_id],
    );
    assert!(hidden_transfer.contains("not_found"), "{hidden_transfer}");

    alpha.stop();
    second.stop();
    beta.stop();
}

#[test]
fn single_tenant_restore_and_host_failover_keep_other_tenant_running() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut alpha = Core::start(tmp.path(), "alpha", true);
    let mut beta = Core::start(tmp.path(), "beta", true);
    let alpha_library_id = alpha.library_id();
    let alpha_env = "SHIORI_HUB_TEST_FAILOVER_ALPHA";
    let alpha_token = alpha.token.clone();
    let alpha_envs = [(alpha_env, alpha_token.as_str())];
    let beta_envs: [(&str, &str); 0] = [];
    let alpha_data = alpha.data_address.clone().expect("alpha data");
    let alpha_admin = alpha.admin_address.clone().expect("alpha admin");

    add_tcp_library(
        &hub_dir,
        "alpha",
        "main",
        &alpha,
        &alpha_envs,
        Some(alpha_env),
        None,
        true,
    );
    add_tcp_library(
        &hub_dir, "beta", "main", &beta, &beta_envs, None, None, false,
    );

    let alpha_root = tmp.path().join("alpha-root");
    let beta_root = tmp.path().join("beta-root");
    fs::create_dir_all(&alpha_root).unwrap();
    fs::create_dir_all(&beta_root).unwrap();
    let alpha_root_id = add_root(&alpha, &alpha_root);
    let beta_root_id = add_root(&beta, &beta_root);
    write_file(&alpha_root, "shared.png", &make_png(31));
    write_file(&beta_root, "shared.png", &make_png(32));
    let alpha_asset = import_asset(&alpha, &alpha_root_id, "shared.png", "Shared Alpha", "/a");
    let beta_asset = import_asset(&beta, &beta_root_id, "shared.png", "Shared Beta", "/b");
    wait_search(&alpha, "Shared Alpha", 1);
    wait_search(&beta, "Shared Beta", 1);

    // Baseline hub views and B data.
    let beta_search_before = hub_json(&hub_dir, "beta", &["search", "Shared Beta"]);
    assert_eq!(
        beta_search_before["items"][0]["library_id"],
        json!(beta.library_id())
    );
    let alpha_events_before = alpha
        .admin()
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("alpha events before");
    let alpha_before_latest = alpha_events_before.latest_seq;
    let pre_backup_event = alpha_events_before
        .events
        .last()
        .cloned()
        .expect("pre-backup event");

    // Backup alpha and restore to a new path while alpha keeps serving.
    let backup_dir = tmp.path().join("alpha-backup");
    let backup = alpha
        .admin()
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("backup alpha");
    let restored_dir = tmp.path().join("alpha-restored");
    let restore = alpha
        .admin()
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup_dir.to_string_lossy().into_owned(),
                target_path: restored_dir.to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        )
        .expect("restore alpha");
    assert_eq!(restore.library_id, backup.library_id);
    let restored_runtime = tmp.path().join("alpha-restored-runtime");
    let restored_library = restored_dir.clone();
    let restored_start_args = [
        "--runtime-dir",
        &restored_runtime.to_string_lossy(),
        "core",
        "start",
        "--library",
        &restored_library.to_string_lossy(),
        "--data-listen",
        "127.0.0.1:0",
        "--admin-listen",
        "127.0.0.1:0",
        "--json",
    ];
    let started_restored = parse_json(&run_raw(&restored_start_args));
    assert_eq!(started_restored["started"], json!(true));
    let restored_data = started_restored["data_listen"]
        .as_str()
        .expect("restored data listen")
        .to_string();
    let restored_admin = started_restored["admin_listen"]
        .as_str()
        .expect("restored admin listen")
        .to_string();
    let restored_token = fs::read_to_string(restored_runtime.join("admin.token"))
        .expect("restored admin token")
        .trim()
        .to_string();
    let mut restored_core = Core {
        library: restored_library.clone(),
        runtime: restored_runtime.clone(),
        stopped: false,
        data_address: Some(restored_data.clone()),
        admin_address: Some(restored_admin.clone()),
        token: restored_token.clone(),
    };
    assert_eq!(restored_core.library_id(), alpha.library_id());
    assert_eq!(
        restored_core
            .admin()
            .admin_tenant_get()
            .expect("restored tenant")
            .tenant_id
            .as_deref(),
        Some("alpha")
    );

    // 1. Failover rejected when the old admin token cannot be obtained, so
    // write ownership cannot be released; the old Core stays online and the
    // registration is unchanged.
    let missing_token = hub_failure_env(
        &hub_dir,
        "alpha",
        &[
            "library",
            "failover",
            "--alias",
            "main",
            "--library",
            &restored_library.to_string_lossy(),
            "--runtime-dir",
            &restored_runtime.to_string_lossy(),
        ],
        &[],
    );
    assert!(
        missing_token.contains("admin_token_unavailable"),
        "{missing_token}"
    );
    let alpha_record_before = hub_json_env(
        &hub_dir,
        "alpha",
        &["library", "probe", "--alias", "main"],
        &alpha_envs,
    );
    assert_eq!(alpha_record_before["libraries"][0]["online"], json!(true));
    let beta_still = hub_json(&hub_dir, "beta", &["search", "Shared Beta"]);
    assert_eq!(
        beta_still["items"][0]["library_id"],
        json!(beta.library_id())
    );

    // 2. Failover rejected when the new library has a different library_id.
    let mismatch = hub_failure_env(
        &hub_dir,
        "alpha",
        &[
            "library",
            "failover",
            "--alias",
            "main",
            "--library",
            &beta.library.to_string_lossy(),
            "--runtime-dir",
            &beta.runtime.to_string_lossy(),
            "--data-address",
            beta.data_address.as_deref().unwrap(),
            "--admin-address",
            beta.admin_address.as_deref().unwrap(),
        ],
        &alpha_envs,
    );
    assert!(mismatch.contains("library_mismatch"), "{mismatch}");
    let alpha_after_mismatch = hub_json_env(&hub_dir, "alpha", &["library", "list"], &alpha_envs);
    assert_eq!(
        alpha_after_mismatch["libraries"][0]["library_dir"],
        json!(alpha.library.to_string_lossy())
    );
    assert_eq!(
        alpha_after_mismatch["libraries"][0]["runtime_dir"],
        json!(alpha.runtime.to_string_lossy())
    );
    // Old alpha was stopped by the failover attempt; restart it on the same
    // registered endpoints and verify the registration still works.
    alpha.mark_stopped();
    let mut alpha = Core::start_at(
        tmp.path(),
        "alpha",
        Some(&alpha_data),
        Some(&alpha_admin),
        true,
    );
    let alpha_restarted = hub_json_env(
        &hub_dir,
        "alpha",
        &["library", "probe", "--alias", "main"],
        &alpha_envs,
    );
    assert_eq!(alpha_restarted["libraries"][0]["online"], json!(true));

    // 3. Failover rejected on tenant mismatch even when library_id matches.
    restored_core
        .admin()
        .admin_tenant_set(
            &TenantSetParams {
                tenant_id: "gamma".to_string(),
            },
            None,
        )
        .expect("set restored tenant gamma");
    let tenant_mismatch = hub_failure_env(
        &hub_dir,
        "alpha",
        &[
            "library",
            "failover",
            "--alias",
            "main",
            "--library",
            &restored_library.to_string_lossy(),
            "--runtime-dir",
            &restored_runtime.to_string_lossy(),
        ],
        &alpha_envs,
    );
    assert!(
        tenant_mismatch.contains("tenant_mismatch"),
        "{tenant_mismatch}"
    );
    let alpha_still_registered = hub_json_env(&hub_dir, "alpha", &["library", "list"], &alpha_envs);
    assert_eq!(
        alpha_still_registered["libraries"][0]["runtime_dir"],
        json!(alpha.runtime.to_string_lossy())
    );
    // Restore the expected tenant and restart old alpha again for the real
    // takeover.
    restored_core
        .admin()
        .admin_tenant_set(
            &TenantSetParams {
                tenant_id: "alpha".to_string(),
            },
            None,
        )
        .expect("restore alpha tenant");
    alpha.mark_stopped();
    let mut alpha = Core::start_at(
        tmp.path(),
        "alpha",
        Some(&alpha_data),
        Some(&alpha_admin),
        true,
    );
    let alpha_probe = hub_json_env(
        &hub_dir,
        "alpha",
        &["library", "probe", "--alias", "main"],
        &alpha_envs,
    );
    assert_eq!(alpha_probe["libraries"][0]["online"], json!(true));

    // B keeps serving while alpha is being recovered.
    let beta_mid = hub_json(&hub_dir, "beta", &["search", "Shared Beta"]);
    assert_eq!(beta_mid["items"][0]["library_id"], json!(beta.library_id()));

    // 4. Successful takeover: old alpha is shut down and verified offline,
    // the restored Core is verified and registered atomically.
    let failover = hub_json_env(
        &hub_dir,
        "alpha",
        &[
            "library",
            "failover",
            "--alias",
            "main",
            "--library",
            &restored_library.to_string_lossy(),
            "--runtime-dir",
            &restored_runtime.to_string_lossy(),
        ],
        &alpha_envs,
    );
    assert_eq!(failover["old_online"], json!(true));
    assert_eq!(failover["shutdown_requested"], json!(true));
    assert_eq!(failover["library"]["alias"], json!("main"));
    assert_eq!(failover["library"]["tenant_id"], json!("alpha"));
    assert_eq!(failover["library"]["library_id"], json!(alpha_library_id));
    assert_eq!(
        failover["library"]["library_dir"],
        json!(restored_library.to_string_lossy())
    );
    assert_eq!(
        failover["library"]["runtime_dir"],
        json!(restored_runtime.to_string_lossy())
    );
    // Old Core write ownership released: endpoint refuses connections.
    let old_admin_offline = ApiClient::connect_admin_tcp(&alpha_admin, alpha.token.clone());
    assert!(
        old_admin_offline.is_err(),
        "old alpha admin endpoint remained online after failover"
    );
    alpha.mark_stopped();
    // Hub now routes alpha to the restored Core.
    let alpha_search_after =
        hub_json_env(&hub_dir, "alpha", &["search", "Shared Alpha"], &alpha_envs);
    assert_eq!(alpha_search_after["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        alpha_search_after["items"][0]["library_id"],
        json!(restored_core.library_id())
    );
    let alpha_asset_after = hub_json_env(
        &hub_dir,
        "alpha",
        &[
            "asset",
            "get",
            "--library",
            "main",
            "--asset-id",
            &alpha_asset.asset_id,
        ],
        &alpha_envs,
    );
    assert_eq!(
        alpha_asset_after["library_id"],
        json!(restored_core.library_id())
    );
    assert_eq!(
        alpha_asset_after["items"][0]["asset"]["asset_id"],
        json!(alpha_asset.asset_id)
    );

    // Hub audit records the failover with tenant and RFC3339 timestamp.
    let state_doc: Value =
        serde_json::from_slice(&fs::read(hub_dir.join("hub.json")).expect("hub state"))
            .expect("state json");
    let failover_audit = state_doc["audit"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["op"] == json!("library.failover"))
        .expect("library.failover audit");
    assert_eq!(failover_audit["tenant_id"], json!("alpha"));
    assert_eq!(failover_audit["detail"]["alias"], json!("main"));
    assert_eq!(
        failover_audit["detail"]["library_id"],
        json!(alpha_asset_after["library_id"])
    );
    assert_eq!(failover_audit["detail"]["tenant_id"], json!("alpha"));
    let at = failover_audit["detail"]["at"].as_str().expect("audit at");
    assert!(is_rfc3339_like(at), "{at}");
    assert!(failover_audit["detail"]["old"].is_object());
    assert!(failover_audit["detail"]["new"].is_object());

    // A's audit and event log continue from the restored history.
    let restored_events = restored_core
        .admin()
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("restored events");
    assert!(restored_events.latest_seq > alpha_before_latest);
    assert!(
        restored_events.events.iter().any(|event| {
            event.seq == pre_backup_event.seq && event.event_type == pre_backup_event.event_type
        }),
        "pre-backup event history must be retained after restore"
    );
    assert!(
        restored_events
            .events
            .iter()
            .any(|event| event.event_type == "library.restored")
    );
    let mut seen_seqs = std::collections::BTreeSet::new();
    for event in &restored_events.events {
        assert!(
            seen_seqs.insert(event.seq),
            "duplicate event seq {}",
            event.seq
        );
    }
    let old_audit = restored_core
        .admin()
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.import_root.add".to_string()),
            limit: Some(50),
            ..AuditReadParams::default()
        })
        .expect("restored audit");
    assert!(!old_audit.events.is_empty(), "pre-backup audit lost");

    // New writes on the restored Core continue event sequencing.
    let get_view = restored_core
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: alpha_asset.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get restored asset")
        .items[0]
        .asset
        .clone()
        .expect("restored asset");
    restored_core
        .admin()
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: alpha_asset.asset_id.clone(),
                    expected_metadata_revision: get_view.metadata_revision,
                    expected_version: Some(get_view.current_version_id.clone()),
                    mode: None,
                    patch: MetadataPatch {
                        summary: Some("after failover".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("write on restored core");
    let after_write_events = restored_core
        .admin()
        .events_read(&EventsReadParams {
            after_seq: Some(restored_events.latest_seq),
            limit: Some(100),
        })
        .expect("events after write");
    assert!(
        after_write_events
            .events
            .iter()
            .any(|event| event.seq > restored_events.latest_seq)
    );

    // B remained available, isolated and writable throughout.
    let beta_search_after = hub_json(&hub_dir, "beta", &["search", "Shared Beta"]);
    assert_eq!(
        beta_search_after["items"][0]["library_id"],
        json!(beta.library_id())
    );
    assert_eq!(
        beta_search_after["items"][0]["asset_id"],
        json!(beta_asset.asset_id)
    );
    let beta_content_after = hub_json(
        &hub_dir,
        "beta",
        &[
            "content",
            "read",
            "--library",
            "main",
            "--asset-id",
            &beta_asset.asset_id,
        ],
    );
    assert_eq!(beta_content_after["library_id"], json!(beta.library_id()));
    let beta_view = beta
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: beta_asset.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get beta asset")
        .items[0]
        .asset
        .clone()
        .expect("beta asset");
    beta.admin()
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: beta_asset.asset_id.clone(),
                    expected_metadata_revision: beta_view.metadata_revision,
                    expected_version: Some(beta_view.current_version_id.clone()),
                    mode: None,
                    patch: MetadataPatch {
                        summary: Some("beta kept working".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("write on beta after alpha failover");
    let beta_audit = beta
        .admin()
        .admin_audit_read(&AuditReadParams {
            command: Some("assets.update_metadata".to_string()),
            limit: Some(20),
            ..AuditReadParams::default()
        })
        .expect("beta audit");
    assert!(!beta_audit.events.is_empty());
    assert!(beta_audit.events.iter().all(
        |event| event.resource.is_none() || event.resource.as_deref() != Some("library:alpha")
    ));
    // Cross-tenant views remain isolated after failover.
    let alpha_search_final =
        hub_json_env(&hub_dir, "alpha", &["search", "Shared Alpha"], &alpha_envs);
    assert_eq!(
        alpha_search_final["items"][0]["library_id"],
        json!(restored_core.library_id())
    );
    let beta_view_final = hub_json(&hub_dir, "beta", &["search", "Shared Beta"]);
    assert_eq!(
        beta_view_final["items"][0]["library_id"],
        json!(beta.library_id())
    );
    let beta_list_final = hub_json(&hub_dir, "beta", &["library", "list"]);
    assert_eq!(
        beta_list_final["libraries"][0]["runtime_dir"],
        json!(beta.runtime.to_string_lossy())
    );

    restored_core.stop();
    beta.stop();
}

#[test]
fn failover_accepts_an_offline_old_library() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut old = Core::start(tmp.path(), "offline-old", true);
    let old_data = old.data_address.clone().expect("old data");
    let old_admin = old.admin_address.clone().expect("old admin");
    let added = add_tcp_library(&hub_dir, "default", "main", &old, &[], None, None, true);
    assert_eq!(
        added["library"]["library_dir"],
        json!(old.library.to_string_lossy())
    );
    let root = tmp.path().join("offline-root");
    fs::create_dir_all(&root).unwrap();
    let root_id = add_root(&old, &root);
    write_file(&root, "sample.png", &make_png(55));
    let asset = import_asset(&old, &root_id, "sample.png", "Offline Takeover", "/o");
    wait_search(&old, "Offline Takeover", 1);

    let backup_dir = tmp.path().join("offline-backup");
    old.admin()
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("backup old");
    let restored_dir = tmp.path().join("offline-restored");
    old.admin()
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup_dir.to_string_lossy().into_owned(),
                target_path: restored_dir.to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        )
        .expect("restore old");
    let restored_runtime = tmp.path().join("offline-restored-runtime");
    let started = parse_json(&run_raw(&[
        "--runtime-dir",
        &restored_runtime.to_string_lossy(),
        "core",
        "start",
        "--library",
        &restored_dir.to_string_lossy(),
        "--data-listen",
        "127.0.0.1:0",
        "--admin-listen",
        "127.0.0.1:0",
        "--json",
    ]));
    assert_eq!(started["started"], json!(true));
    let restored_token = fs::read_to_string(restored_runtime.join("admin.token"))
        .expect("restored token")
        .trim()
        .to_string();
    let mut restored = Core {
        library: restored_dir.clone(),
        runtime: restored_runtime.clone(),
        stopped: false,
        data_address: started["data_listen"].as_str().map(str::to_string),
        admin_address: started["admin_listen"].as_str().map(str::to_string),
        token: restored_token,
    };
    let expected_library_id = restored.library_id();

    // Old Core goes offline (endpoints gone, lock released) before failover.
    old.stop();
    // Stop also marks the runtime endpoints gone; verify the old endpoint is
    // really unreachable before invoking failover.
    assert!(ApiClient::connect_admin_tcp(&old_admin, old.token.clone()).is_err());
    let _ = old_data;
    let result = hub_json(
        &hub_dir,
        "default",
        &[
            "library",
            "failover",
            "--alias",
            "main",
            "--library",
            &restored_dir.to_string_lossy(),
            "--runtime-dir",
            &restored_runtime.to_string_lossy(),
        ],
    );
    assert_eq!(result["old_online"], json!(false));
    assert_eq!(result["shutdown_requested"], json!(false));
    assert_eq!(result["library"]["library_id"], json!(expected_library_id));
    assert_eq!(
        result["library"]["library_dir"],
        json!(restored_dir.to_string_lossy())
    );
    let search = hub_json(&hub_dir, "default", &["search", "Offline Takeover"]);
    assert_eq!(search["items"].as_array().unwrap().len(), 1);
    assert_eq!(search["items"][0]["asset_id"], json!(asset.asset_id));
    assert_eq!(search["items"][0]["library_id"], json!(expected_library_id));
    restored.stop();
    old.mark_stopped();
}

#[test]
fn token_file_relative_path_is_absolutized_and_fields_match_contract() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let core = Core::start(tmp.path(), "filecore", true);
    let tokens_dir = tmp.path().join("tokens");
    fs::create_dir_all(&tokens_dir).expect("tokens dir");
    let relative = "tokens/filecore-admin.token";
    let absolute = tokens_dir.join("filecore-admin.token");
    fs::write(&absolute, format!("{}\n", core.token)).expect("write token file");
    let canonical = fs::canonicalize(&absolute).expect("canonical token path");

    let args: Vec<String> = vec![
        "--hub-dir".to_string(),
        hub_dir.to_string_lossy().into_owned(),
        "--tenant".to_string(),
        "alpha".to_string(),
        "--json".to_string(),
        "hub".to_string(),
        "library".to_string(),
        "add".to_string(),
        "--alias".to_string(),
        "main".to_string(),
        "--library".to_string(),
        core.library.to_string_lossy().into_owned(),
        "--runtime-dir".to_string(),
        core.runtime.to_string_lossy().into_owned(),
        "--data-address".to_string(),
        core.data_address.clone().expect("data address"),
        "--admin-address".to_string(),
        core.admin_address.clone().expect("admin address"),
        "--admin-token-file".to_string(),
        relative.to_string(),
    ];
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = run_in_dir_env(tmp.path(), &refs, &[]);
    let added = parse_json(&output);
    assert_eq!(
        added["library"]["admin_token_file"],
        json!(canonical.to_string_lossy())
    );
    assert!(added["library"].get("admin_token_env").is_none());
    assert!(added["library"].get("admin_auth_file").is_none());
    assert!(added["library"].get("admin_auth_env").is_none());

    let state_text = fs::read_to_string(hub_dir.join("hub.json")).expect("hub state");
    assert!(
        !state_text.contains(&core.token),
        "token value must never enter hub state"
    );
    assert!(!state_text.contains("admin_auth_file"), "{state_text}");
    assert!(!state_text.contains("admin_auth_env"), "{state_text}");
    let state: Value = serde_json::from_str(&state_text).expect("state json");
    assert_eq!(
        state["libraries"][0]["admin_token_file"],
        json!(canonical.to_string_lossy())
    );

    // Subsequent hub commands run from another working directory and still
    // find the token file through the stored absolute path.
    let probe = hub_json(&hub_dir, "alpha", &["library", "probe", "--alias", "main"]);
    assert_eq!(probe["libraries"][0]["online"], json!(true), "{probe}");
    let listed = hub_json(&hub_dir, "alpha", &["library", "list"]);
    assert_eq!(
        listed["libraries"][0]["admin_token_file"],
        json!(canonical.to_string_lossy())
    );
}

#[test]
fn library_add_rejects_mismatched_data_channel_instance() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut old = Core::start(tmp.path(), "data-old", true);
    let token_env = "SHIORI_HUB_TEST_DATA_MISMATCH";
    let old_envs = [(token_env, old.token.as_str())];

    let backup_dir = tmp.path().join("data-backup");
    old.admin()
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("backup old");
    let restored_dir = tmp.path().join("data-restored");
    old.admin()
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup_dir.to_string_lossy().into_owned(),
                target_path: restored_dir.to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        )
        .expect("restore old");
    let restored_runtime = tmp.path().join("data-restored-runtime");
    let mut restored = start_existing_core(&restored_dir, &restored_runtime);
    assert_eq!(restored.library_id(), old.library_id());

    // Admin endpoint is the original Core while the data endpoint belongs to
    // the restored copy with the same library_id but a different instance.
    let failure = hub_failure_env(
        &hub_dir,
        "default",
        &[
            "library",
            "add",
            "--alias",
            "main",
            "--library",
            &old.library.to_string_lossy(),
            "--runtime-dir",
            &old.runtime.to_string_lossy(),
            "--data-address",
            restored.data_address.as_deref().expect("restored data"),
            "--admin-address",
            old.admin_address.as_deref().expect("old admin"),
            "--admin-token-env",
            token_env,
        ],
        &old_envs,
    );
    assert!(failure.contains("library_mismatch"), "{failure}");
    let listed = hub_json_env(&hub_dir, "default", &["library", "list"], &old_envs);
    assert_eq!(listed["libraries"].as_array().unwrap().len(), 0);

    // Correct endpoints then register successfully.
    let added = add_tcp_library(
        &hub_dir,
        "default",
        "main",
        &old,
        &old_envs,
        Some(token_env),
        None,
        true,
    );
    assert_eq!(added["library"]["library_id"], json!(old.library_id()));
    restored.stop();
    old.stop();
}

#[test]
fn concurrent_tenant_add_has_one_winner_and_rebind_blocks_hub_operations() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut main = Core::start(tmp.path(), "race-main", true);
    let mut second = Core::start(tmp.path(), "race-second", true);
    let token_env = "SHIORI_HUB_TEST_RACE_TOKEN";
    let main_token = main.token.clone();
    let hub_str = hub_dir.to_string_lossy().into_owned();
    let library_str = main.library.to_string_lossy().into_owned();
    let runtime_str = main.runtime.to_string_lossy().into_owned();
    let data = main.data_address.clone().expect("data");
    let admin = main.admin_address.clone().expect("admin");

    let spawn_add = |tenant: &'static str| {
        let hub_str = hub_str.clone();
        let library_str = library_str.clone();
        let runtime_str = runtime_str.clone();
        let data = data.clone();
        let admin = admin.clone();
        let token = main_token.clone();
        std::thread::spawn(move || {
            let mut command = Command::new(shiori_bin());
            command
                .args([
                    "--hub-dir",
                    &hub_str,
                    "--tenant",
                    tenant,
                    "--json",
                    "hub",
                    "library",
                    "add",
                    "--alias",
                    "main",
                    "--library",
                    &library_str,
                    "--runtime-dir",
                    &runtime_str,
                    "--data-address",
                    &data,
                    "--admin-address",
                    &admin,
                    "--admin-token-env",
                    token_env,
                ])
                .env("SHIORI_CORE_BIN", core_bin())
                .env(token_env, token);
            command.output().expect("run add")
        })
    };
    let first = spawn_add("alpha");
    let second_handle = spawn_add("beta");
    let outputs = [
        ("alpha", first.join().expect("join alpha")),
        ("beta", second_handle.join().expect("join beta")),
    ];
    let mut winner: Option<&'static str> = None;
    let mut loser: Option<&'static str> = None;
    for (tenant, output) in &outputs {
        if output.status.success() {
            assert!(winner.is_none(), "only one tenant may register the Core");
            winner = Some(tenant);
            let value: Value = serde_json::from_slice(&output.stdout).expect("success json");
            assert_eq!(value["library"]["alias"], json!("main"));
            assert_eq!(value["library"]["tenant_id"], json!(tenant));
        } else {
            loser = Some(tenant);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains("tenant_mismatch"), "{stderr}");
        }
    }
    let winner = winner.expect("one tenant must win");
    let loser = loser.expect("one tenant must lose");
    assert_eq!(
        main.admin()
            .admin_tenant_get()
            .expect("bound tenant")
            .tenant_id
            .as_deref(),
        Some(winner)
    );
    let winner_list = hub_json(&hub_dir, winner, &["library", "list"]);
    assert_eq!(winner_list["libraries"].as_array().unwrap().len(), 1);
    let loser_list = hub_json(&hub_dir, loser, &["library", "list"]);
    assert_eq!(loser_list["libraries"].as_array().unwrap().len(), 0);

    // Register a second library for the same tenant so transfer planning can
    // resolve both endpoints before checking the source session.
    let second_token_file = tmp.path().join("race-second.token");
    fs::write(&second_token_file, format!("{}\n", second.token)).expect("write second token");
    let added_second = add_tcp_library(
        &hub_dir,
        winner,
        "second",
        &second,
        &[],
        None,
        Some(&second_token_file),
        true,
    );
    assert_eq!(added_second["library"]["tenant_id"], json!(winner));

    // Admin rebinding a Core after registration makes every Hub operation
    // re-check and fail with tenant_mismatch.
    main.admin()
        .admin_tenant_set(
            &TenantSetParams {
                tenant_id: "intruder".to_string(),
            },
            None,
        )
        .expect("rebind main core");
    let main_envs = [(token_env, main_token.as_str())];
    let probe = hub_json_env(
        &hub_dir,
        winner,
        &["library", "probe", "--alias", "main"],
        &main_envs,
    );
    assert_eq!(probe["libraries"][0]["online"], json!(true), "{probe}");
    assert_eq!(probe["libraries"][0]["matches_registration"], json!(false));
    assert_eq!(
        probe["libraries"][0]["error_code"],
        json!("tenant_mismatch")
    );
    let search_failure = hub_failure_env(&hub_dir, winner, &["search", "anything"], &main_envs);
    assert!(
        search_failure.contains("tenant_mismatch"),
        "{search_failure}"
    );
    let route_failure = hub_failure_env(
        &hub_dir,
        winner,
        &[
            "asset",
            "get",
            "--library",
            "main",
            "--asset-id",
            "00000000-0000-7000-8000-000000000000",
        ],
        &main_envs,
    );
    assert!(route_failure.contains("tenant_mismatch"), "{route_failure}");
    let transfer_failure = hub_failure_env(
        &hub_dir,
        winner,
        &[
            "transfer",
            "plan",
            "--source",
            "main",
            "--target",
            "second",
            "--asset-id",
            "00000000-0000-7000-8000-000000000000",
        ],
        &main_envs,
    );
    assert!(
        transfer_failure.contains("tenant_mismatch"),
        "{transfer_failure}"
    );
    second.stop();
    main.stop();
}

#[test]
fn failover_requires_verified_write_ownership_release() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut old = Core::start(tmp.path(), "verify-old", true);
    let token_env = "SHIORI_HUB_TEST_FAILOVER_VERIFY";
    let old_token = old.token.clone();
    let old_envs = [(token_env, old_token.as_str())];
    add_tcp_library(
        &hub_dir,
        "default",
        "main",
        &old,
        &old_envs,
        Some(token_env),
        None,
        true,
    );

    let backup_dir = tmp.path().join("verify-backup");
    old.admin()
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("backup old");
    let restored_dir = tmp.path().join("verify-restored");
    old.admin()
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup_dir.to_string_lossy().into_owned(),
                target_path: restored_dir.to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        )
        .expect("restore old");
    let restored_runtime = tmp.path().join("verify-restored-runtime");
    let mut restored = start_existing_core(&restored_dir, &restored_runtime);
    let failover_args = [
        "library",
        "failover",
        "--alias",
        "main",
        "--library",
        &restored_dir.to_string_lossy(),
        "--runtime-dir",
        &restored_runtime.to_string_lossy(),
        "--timeout-seconds",
        "1",
    ];

    let state_path = hub_dir.join("hub.json");
    let original_state: Value =
        serde_json::from_slice(&fs::read(&state_path).expect("read state")).expect("state json");

    // Even while the old Core can be explicitly shut down, an invisible
    // library directory cannot prove local lock release and must be rejected.
    let online_hidden = tmp.path().join("verify-old-online-hidden");
    let mut hidden_state = original_state.clone();
    hidden_state["libraries"][0]["library_dir"] = json!(online_hidden.to_string_lossy());
    fs::write(
        &state_path,
        serde_json::to_vec_pretty(&hidden_state).unwrap(),
    )
    .unwrap();
    let online_hidden_failure = hub_failure_env(&hub_dir, "default", &failover_args, &old_envs);
    assert!(
        online_hidden_failure.contains("write_ownership_unverified"),
        "{online_hidden_failure}"
    );
    old.admin()
        .server_info()
        .expect("old Core remains online after rejected failover");
    fs::write(
        &state_path,
        serde_json::to_vec_pretty(&original_state).unwrap(),
    )
    .unwrap();
    let listed_after_hidden = hub_json_env(&hub_dir, "default", &["library", "list"], &old_envs);
    assert_eq!(
        listed_after_hidden["libraries"][0]["library_dir"],
        json!(old.library.to_string_lossy())
    );
    assert_eq!(
        listed_after_hidden["libraries"][0]["runtime_dir"],
        json!(old.runtime.to_string_lossy())
    );

    old.stop();
    // The endpoint is gone but another process still holds core.lock: failover
    // must refuse after the timeout and leave the registration unchanged.
    let lock_path = old.library.join("core.lock");
    let lock_file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock_path)
        .expect("open core.lock");
    lock_file.lock().expect("hold core.lock");
    let held_failure = hub_failure_env(&hub_dir, "default", &failover_args, &old_envs);
    assert!(
        held_failure.contains("old_core_still_online"),
        "{held_failure}"
    );
    lock_file.unlock().expect("release core.lock");
    drop(lock_file);

    // An unreachable/timing-out old endpoint with no explicit shutdown evidence
    // must be rejected as unverified rather than treated as offline.
    let original_admin = original_state["libraries"][0]["admin_address"].clone();
    let mut edited = original_state.clone();
    edited["libraries"][0]["admin_address"] = json!("192.0.2.1:1");
    fs::write(&state_path, serde_json::to_vec_pretty(&edited).unwrap()).unwrap();
    let unreachable_envs = [
        (token_env, old_token.as_str()),
        ("SHIORI_ALLOW_REMOTE_HUB_CONNECT", "1"),
    ];
    let unreachable_failure =
        hub_failure_env(&hub_dir, "default", &failover_args, &unreachable_envs);
    assert!(
        unreachable_failure.contains("write_ownership_unverified"),
        "{unreachable_failure}"
    );
    let mut restored_state = original_state.clone();
    restored_state["libraries"][0]["admin_address"] = original_admin;
    fs::write(
        &state_path,
        serde_json::to_vec_pretty(&restored_state).unwrap(),
    )
    .unwrap();

    // A missing library directory cannot provide lock proof and has no
    // shutdown evidence, so it is rejected as unverified.
    let hidden_library = tmp.path().join("verify-old-hidden");
    let mut missing_state = original_state.clone();
    missing_state["libraries"][0]["library_dir"] = json!(hidden_library.to_string_lossy());
    fs::write(
        &state_path,
        serde_json::to_vec_pretty(&missing_state).unwrap(),
    )
    .unwrap();
    let missing_dir_failure = hub_failure_env(&hub_dir, "default", &failover_args, &old_envs);
    assert!(
        missing_dir_failure.contains("write_ownership_unverified"),
        "{missing_dir_failure}"
    );
    fs::write(
        &state_path,
        serde_json::to_vec_pretty(&original_state).unwrap(),
    )
    .unwrap();
    let listed = hub_json_env(&hub_dir, "default", &["library", "list"], &old_envs);
    assert_eq!(
        listed["libraries"][0]["runtime_dir"],
        json!(old.runtime.to_string_lossy())
    );
    restored.stop();
    old.mark_stopped();
}

#[test]
fn transfer_missing_size_is_recomputed_and_resume_rechecks_quota() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut source = Core::start(tmp.path(), "size-source", true);
    let mut target = Core::start(tmp.path(), "size-target", true);
    let source_token_file = tmp.path().join("size-source.token");
    let target_token_file = tmp.path().join("size-target.token");
    fs::write(&source_token_file, format!("{}\n", source.token)).expect("source token");
    fs::write(&target_token_file, format!("{}\n", target.token)).expect("target token");
    add_tcp_library(
        &hub_dir,
        "default",
        "source",
        &source,
        &[],
        None,
        Some(&source_token_file),
        true,
    );
    add_tcp_library(
        &hub_dir,
        "default",
        "target",
        &target,
        &[],
        None,
        Some(&target_token_file),
        true,
    );
    let root = tmp.path().join("size-root");
    fs::create_dir_all(&root).unwrap();
    let root_id = add_root(&source, &root);
    write_file(&root, "transfer.png", &make_png(77));
    let asset = import_asset(&source, &root_id, "transfer.png", "Transfer Size", "/s");
    let plan = hub_json(
        &hub_dir,
        "default",
        &[
            "transfer",
            "plan",
            "--source",
            "source",
            "--target",
            "target",
            "--asset-id",
            &asset.asset_id,
        ],
    );
    let transfer_id = plan["transfer_id"]
        .as_str()
        .expect("transfer id")
        .to_string();
    let original_size = plan["total_size_bytes"].as_u64().expect("size");
    assert!(original_size > 0);

    // Drop the stored size to simulate an older/partial record; quota checks
    // must recompute it instead of treating the transfer as zero bytes.
    let state_path = hub_dir.join("hub.json");
    let mut state: Value =
        serde_json::from_slice(&fs::read(&state_path).expect("state")).expect("state json");
    let record = state["transfers"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|record| record["transfer_id"] == json!(transfer_id))
        .expect("transfer record");
    record.as_object_mut().unwrap().remove("total_size_bytes");
    fs::write(&state_path, serde_json::to_vec_pretty(&state).unwrap()).unwrap();

    // Simulate a concurrent quota reduction while commit is waiting for the
    // hub state lock: the in-lock recheck must reject the already-started
    // commit instead of applying the stale pre-lock quota snapshot.
    let lock_file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(hub_dir.join(".hub.lock"))
        .expect("open hub lock");
    lock_file.lock().expect("hold hub lock");
    let hub_args = [
        "--hub-dir",
        &hub_dir.to_string_lossy(),
        "--tenant",
        "default",
        "--json",
        "hub",
        "transfer",
        "commit",
        "--transfer-id",
        &transfer_id,
    ];
    let mut commit_child = Command::new(shiori_bin());
    commit_child
        .args(hub_args)
        .env("SHIORI_CORE_BIN", core_bin())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let commit_child = commit_child.spawn().expect("spawn concurrent commit");
    std::thread::sleep(Duration::from_millis(150));
    let mut locked_state: Value =
        serde_json::from_slice(&fs::read(&state_path).expect("state")).expect("state json");
    locked_state["tenant_quotas"]["default"] =
        json!({ "max_libraries": 2, "max_transfer_bytes": 1 });
    fs::write(
        &state_path,
        serde_json::to_vec_pretty(&locked_state).unwrap(),
    )
    .unwrap();
    lock_file.unlock().expect("release hub lock");
    drop(lock_file);
    let commit_output = commit_child.wait_with_output().expect("wait commit child");
    assert!(
        !commit_output.status.success(),
        "concurrent quota reduction must block commit: stdout={} stderr={}",
        String::from_utf8_lossy(&commit_output.stdout),
        String::from_utf8_lossy(&commit_output.stderr)
    );
    let commit_blocked = String::from_utf8_lossy(&commit_output.stderr).into_owned();
    assert!(
        commit_blocked.contains("quota_exceeded"),
        "{commit_blocked}"
    );
    assert!(
        commit_blocked.contains("max_transfer_bytes"),
        "{commit_blocked}"
    );
    let resume_blocked = hub_failure(
        &hub_dir,
        "default",
        &["transfer", "resume", "--transfer-id", &transfer_id],
    );
    assert!(
        resume_blocked.contains("quota_exceeded"),
        "{resume_blocked}"
    );

    hub_json(&hub_dir, "default", &["tenant", "set-quota", "--clear"]);
    let committed = hub_json(
        &hub_dir,
        "default",
        &["transfer", "commit", "--transfer-id", &transfer_id],
    );
    assert_eq!(committed["state"], json!("completed"), "{committed}");
    let final_state: Value =
        serde_json::from_slice(&fs::read(&state_path).expect("state")).expect("state json");
    let restored_record = final_state["transfers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["transfer_id"] == json!(transfer_id))
        .expect("transfer record");
    assert_eq!(
        restored_record["total_size_bytes"].as_u64(),
        Some(original_size)
    );
    target.stop();
    source.stop();
}

#[test]
fn core_restart_preserves_tcp_listeners_and_remote_bind_opt_in() {
    let tmp = tempfile::tempdir().expect("tmp");
    let library = tmp.path().join("restart-library");
    let runtime = tmp.path().join("restart-runtime");
    let runtime_str = runtime.to_string_lossy().into_owned();
    let library_str = library.to_string_lossy().into_owned();
    let start_args = [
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
    let started = parse_json(&run_raw(&start_args));
    let data_addr = started["data_listen"]
        .as_str()
        .expect("data listen")
        .to_string();
    let admin_addr = started["admin_listen"]
        .as_str()
        .expect("admin listen")
        .to_string();
    let restarted = parse_json(&run_raw(&[
        "--runtime-dir",
        &runtime_str,
        "core",
        "restart",
        "--json",
    ]));
    assert_eq!(restarted["data_listen"], json!(data_addr));
    assert_eq!(restarted["admin_listen"], json!(admin_addr));
    let token = fs::read_to_string(runtime.join("admin.token"))
        .expect("admin token")
        .trim()
        .to_string();
    let mut admin = ApiClient::connect_admin_tcp(&admin_addr, token.clone())
        .expect("reconnect admin tcp after restart");
    assert!(admin.admin_server_info().is_ok());
    let _ = run_raw(&["--runtime-dir", &runtime_str, "core", "stop", "--json"]);

    // Non-loopback listeners were explicitly opted into before restart; the
    // restart request itself carries no env var but must preserve the opt-in.
    let remote_runtime = tmp.path().join("remote-runtime");
    let remote_library = tmp.path().join("remote-library");
    let remote_runtime_str = remote_runtime.to_string_lossy().into_owned();
    let remote_library_str = remote_library.to_string_lossy().into_owned();
    let remote_start_args = [
        "--runtime-dir",
        &remote_runtime_str,
        "core",
        "start",
        "--library",
        &remote_library_str,
        "--data-listen",
        "0.0.0.0:0",
        "--admin-listen",
        "0.0.0.0:0",
        "--json",
    ];
    let remote_started = parse_json(&run_raw_env(
        &remote_start_args,
        &[("SHIORI_ALLOW_REMOTE_BIND", "1")],
    ));
    let remote_data = remote_started["data_listen"]
        .as_str()
        .expect("remote data listen")
        .to_string();
    let remote_admin = remote_started["admin_listen"]
        .as_str()
        .expect("remote admin listen")
        .to_string();
    assert!(remote_data.starts_with("0.0.0.0:"), "{remote_data}");
    assert!(remote_admin.starts_with("0.0.0.0:"), "{remote_admin}");
    let remote_restarted = parse_json(&run_raw(&[
        "--runtime-dir",
        &remote_runtime_str,
        "core",
        "restart",
        "--json",
    ]));
    assert_eq!(remote_restarted["data_listen"], json!(remote_data));
    assert_eq!(remote_restarted["admin_listen"], json!(remote_admin));
    let _ = run_raw(&[
        "--runtime-dir",
        &remote_runtime_str,
        "core",
        "stop",
        "--json",
    ]);
}

#[test]
fn cross_tenant_duplicate_runtime_dir_is_rejected() {
    let tmp = tempfile::tempdir().expect("tmp");
    let hub_dir = tmp.path().join("hub");
    let mut first = Core::start(tmp.path(), "dup-first", true);
    let first_token_file = tmp.path().join("dup-first.token");
    fs::write(&first_token_file, format!("{}\n", first.token)).expect("first token");
    add_tcp_library(
        &hub_dir,
        "alpha",
        "main",
        &first,
        &[],
        None,
        Some(&first_token_file),
        true,
    );
    first.stop();

    // Start a different library in the same runtime directory; the Hub must
    // reject a second tenant registering that runtime path even though the
    // Core/library identity is new.
    let second_library = tmp.path().join("dup-second").join("library");
    let second = start_existing_core(&second_library, &first.runtime);
    let second_token_file = tmp.path().join("dup-second.token");
    fs::write(&second_token_file, format!("{}\n", second.token)).expect("second token");
    let failure = hub_failure(
        &hub_dir,
        "beta",
        &[
            "library",
            "add",
            "--alias",
            "main",
            "--library",
            &second.library.to_string_lossy(),
            "--runtime-dir",
            &first.runtime.to_string_lossy(),
            "--data-address",
            second.data_address.as_deref().expect("second data"),
            "--admin-address",
            second.admin_address.as_deref().expect("second admin"),
            "--admin-token-file",
            &second_token_file.to_string_lossy(),
        ],
    );
    assert!(failure.contains("runtime_dir_exists"), "{failure}");
    let alpha_list = hub_json(&hub_dir, "alpha", &["library", "list"]);
    assert_eq!(alpha_list["libraries"].as_array().unwrap().len(), 1);
    let beta_list = hub_json(&hub_dir, "beta", &["library", "list"]);
    assert_eq!(beta_list["libraries"].as_array().unwrap().len(), 0);
    let mut second = second;
    second.stop();
    first.mark_stopped();
}

fn search_service_raw(core: &Core, args: &[&str], envs: &[(&str, &str)]) -> Output {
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

fn cli_search(core: &Core, query: &str) -> Value {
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

#[test]
fn search_service_cli_config_sync_audit_and_restore_rebuild() {
    let tmp = tempfile::tempdir().expect("tmp");
    let core = Core::start(tmp.path(), "search-cli", false);
    let sample_root = tmp.path().join("search-samples");
    write_file(&sample_root, "alpha.png", &make_png(1));
    write_file(&sample_root, "beta.png", &make_png(2));
    let root_id = add_root(&core, &sample_root);
    let alpha = import_asset(&core, &root_id, "alpha.png", "Alpha Search Sample", "/");
    let beta = import_asset(&core, &root_id, "beta.png", "Beta Search Sample", "/");
    wait_search(&core, "Alpha", 1);
    assert_ne!(alpha.asset_id, beta.asset_id);

    // Baseline query with the search service off.
    let baseline = cli_search(&core, "Alpha");
    let baseline_ids: Vec<String> = baseline["items"]
        .as_array()
        .expect("baseline items")
        .iter()
        .map(|item| item["asset_id"].as_str().expect("asset id").to_string())
        .collect();
    assert_eq!(baseline_ids, vec![alpha.asset_id.clone()]);
    assert!(
        baseline["retrieval"].get("search_service").is_none(),
        "{baseline}"
    );

    // Default configuration: disabled, no endpoint, no snapshot.
    let initial = parse_json(&search_service_raw(&core, &["--json", "get"], &[]));
    assert_eq!(initial["enabled"], json!(false));
    assert!(initial.get("endpoint").is_none(), "{initial}");
    assert_eq!(initial["snapshot_exists"], json!(false));
    assert_eq!(initial["snapshot_valid"], json!(false));
    assert_eq!(initial["snapshot_in_sync"], json!(false));
    assert_eq!(initial["snapshot_document_count"], json!(0));
    let human_get = search_service_raw(&core, &["get"], &[]);
    assert!(human_get.status.success());
    let human_text = String::from_utf8_lossy(&human_get.stdout);
    assert!(human_text.contains("enabled=false"), "{human_text}");
    assert!(human_text.contains("snapshot_exists=false"), "{human_text}");

    // Validation: endpoint required when enabling, literal loopback by default.
    let missing_endpoint = search_service_raw(&core, &["--json", "set", "--enabled", "true"], &[]);
    assert!(!missing_endpoint.status.success());
    let stderr = String::from_utf8_lossy(&missing_endpoint.stderr);
    assert!(stderr.contains("endpoint_required"), "{stderr}");
    for (endpoint, expected) in [
        ("http://127.0.0.1:8080", "invalid_endpoint"),
        ("localhost:8080", "invalid_endpoint"),
        ("127.0.0.1:0", "invalid_endpoint"),
        ("192.0.2.10:9000", "non_loopback_endpoint"),
    ] {
        let output = search_service_raw(
            &core,
            &["--json", "set", "--enabled", "true", "--endpoint", endpoint],
            &[],
        );
        assert!(!output.status.success(), "{endpoint} unexpectedly accepted");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(expected), "{endpoint}: {stderr}");
        assert!(!stderr.contains("Alpha Search Sample"), "{stderr}");
    }

    // Explicit opt-in on the Core process accepts a non-loopback endpoint;
    // restarting Core without the switch makes sync reject it again.
    let mut remote = Core::start_with_env(
        tmp.path(),
        "search-cli-remote",
        &[("SHIORI_ALLOW_REMOTE_SEARCH_SERVICE", "1")],
    );
    let remote_set = parse_json(&search_service_raw(
        &remote,
        &[
            "--json",
            "set",
            "--enabled",
            "true",
            "--endpoint",
            "192.0.2.10:9000",
        ],
        &[],
    ));
    assert_eq!(remote_set["enabled"], json!(true));
    assert_eq!(remote_set["endpoint"], json!("192.0.2.10:9000"));
    assert_eq!(remote_set["changed"], json!(true));
    let remote_runtime = remote.runtime.to_string_lossy().into_owned();
    let restarted = parse_json(&run_raw(&[
        "--runtime-dir",
        &remote_runtime,
        "--json",
        "core",
        "restart",
    ]));
    assert_eq!(restarted["restarted"], json!(true));
    let sync_rejected = search_service_raw(&remote, &["--json", "sync"], &[]);
    assert!(!sync_rejected.status.success());
    let stderr = String::from_utf8_lossy(&sync_rejected.stderr);
    assert!(stderr.contains("non_loopback_endpoint"), "{stderr}");
    remote.stop();

    // Loopback configuration, idempotent replay and conflict.
    let first = parse_json(&search_service_raw(
        &core,
        &[
            "--json",
            "set",
            "--enabled",
            "true",
            "--endpoint",
            "127.0.0.1:19001",
            "--idempotency-key",
            "ss-set-1",
        ],
        &[],
    ));
    assert_eq!(first["enabled"], json!(true));
    assert_eq!(first["endpoint"], json!("127.0.0.1:19001"));
    assert_eq!(first["changed"], json!(true));
    let replay = parse_json(&search_service_raw(
        &core,
        &[
            "--json",
            "set",
            "--enabled",
            "true",
            "--endpoint",
            "127.0.0.1:19001",
            "--idempotency-key",
            "ss-set-1",
        ],
        &[],
    ));
    assert_eq!(replay, first);
    let unchanged = parse_json(&search_service_raw(
        &core,
        &[
            "--json",
            "set",
            "--enabled",
            "true",
            "--endpoint",
            "127.0.0.1:19001",
        ],
        &[],
    ));
    assert_eq!(unchanged["changed"], json!(false));
    let conflict = search_service_raw(
        &core,
        &[
            "--json",
            "set",
            "--enabled",
            "true",
            "--endpoint",
            "127.0.0.1:19002",
            "--idempotency-key",
            "ss-set-1",
        ],
        &[],
    );
    assert!(!conflict.status.success());
    let stderr = String::from_utf8_lossy(&conflict.stderr);
    assert!(
        stderr.contains("idempotency_key_reused_with_different_params"),
        "{stderr}"
    );

    // Successful changes are audited and emit events.
    let mut admin = core.admin();
    let audit = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.search_service.set".to_string()),
            limit: Some(50),
            ..AuditReadParams::default()
        })
        .expect("audit");
    assert_eq!(
        audit
            .events
            .iter()
            .filter(|event| event.result == AuditOutcome::Ok)
            .count(),
        1
    );
    let events = admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(200),
        })
        .expect("events");
    assert_eq!(
        events
            .events
            .iter()
            .filter(|event| event.event_type == "search_service.changed")
            .count(),
        1
    );

    // Explicit sync writes a private schema v2 snapshot and reports stable fields.
    let sync = parse_json(&search_service_raw(
        &core,
        &["--json", "sync", "--idempotency-key", "ss-sync-1"],
        &[],
    ));
    assert_eq!(sync["library_id"], json!(core.library_id()));
    assert_eq!(sync["document_count"], json!(2));
    assert_eq!(sync["snapshot_sha256"].as_str().expect("sha").len(), 64);
    assert!(is_rfc3339_like(
        sync["generated_at"].as_str().expect("generated_at")
    ));
    let snapshot_path = PathBuf::from(sync["snapshot_path"].as_str().expect("snapshot path"));
    assert!(
        snapshot_path.ends_with(
            Path::new("derived")
                .join("search_service")
                .join("snapshot.json")
        )
    );
    let snapshot_bytes = fs::read(&snapshot_path).expect("snapshot bytes");
    let snapshot: Value = serde_json::from_slice(&snapshot_bytes).expect("snapshot json");
    assert_eq!(snapshot["schema_version"], json!(2));
    assert_eq!(
        snapshot["documents"].as_array().expect("documents").len(),
        2
    );
    let sync_replay = parse_json(&search_service_raw(
        &core,
        &["--json", "sync", "--idempotency-key", "ss-sync-1"],
        &[],
    ));
    assert_eq!(sync_replay, sync);
    let human_sync = search_service_raw(&core, &["sync", "--idempotency-key", "ss-sync-1"], &[]);
    assert!(human_sync.status.success());
    let human_text = String::from_utf8_lossy(&human_sync.stdout);
    assert!(human_text.contains("document_count=2"), "{human_text}");
    assert!(human_text.contains("index_generation="), "{human_text}");
    assert!(human_text.contains("snapshot_sha256="), "{human_text}");

    let status = parse_json(&search_service_raw(&core, &["--json", "get"], &[]));
    assert_eq!(status["enabled"], json!(true));
    assert_eq!(status["snapshot_exists"], json!(true));
    assert_eq!(status["snapshot_valid"], json!(true));
    assert_eq!(status["snapshot_in_sync"], json!(true));
    assert_eq!(status["snapshot_document_count"], json!(2));
    assert_eq!(status["snapshot_sha256"], sync["snapshot_sha256"]);
    assert_eq!(
        status["snapshot_index_generation"],
        sync["index_generation"]
    );

    let sync_audit = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.search_service.sync".to_string()),
            limit: Some(50),
            ..AuditReadParams::default()
        })
        .expect("sync audit");
    assert_eq!(
        sync_audit
            .events
            .iter()
            .filter(|event| event.result == AuditOutcome::Ok)
            .count(),
        1
    );

    // Backup/restore preserves the service configuration while clearing the
    // derived snapshot; sync rebuilds it in the restored library.
    let backup_dir = tmp.path().join("search-backup");
    let backup_dir_str = backup_dir.to_string_lossy().into_owned();
    let runtime_str = core.runtime.to_string_lossy().into_owned();
    let backup_output = run_raw(&[
        "--runtime-dir",
        &runtime_str,
        "--json",
        "backup",
        "create",
        "--destination",
        &backup_dir_str,
    ]);
    let backup = parse_json(&backup_output);
    assert_eq!(backup["library_id"], json!(core.library_id()));
    let restored_library = tmp.path().join("search-restored-library");
    let restored_library_str = restored_library.to_string_lossy().into_owned();
    let restore_output = run_raw(&[
        "--runtime-dir",
        &runtime_str,
        "--json",
        "backup",
        "restore",
        "--backup-path",
        &backup_dir_str,
        "--target-path",
        &restored_library_str,
    ]);
    let restore = parse_json(&restore_output);
    assert_eq!(restore["library_id"], backup["library_id"]);
    assert_eq!(restore["derived_cleared"], json!(true));
    assert!(
        !restored_library
            .join("derived")
            .join("search_service")
            .join("snapshot.json")
            .exists()
    );
    let restored_runtime = tmp.path().join("search-restored-runtime");
    let restored = start_existing_core(&restored_library, &restored_runtime);
    let restored_status = parse_json(&search_service_raw(&restored, &["--json", "get"], &[]));
    assert_eq!(restored_status["enabled"], json!(true));
    assert_eq!(restored_status["endpoint"], json!("127.0.0.1:19001"));
    assert_eq!(restored_status["snapshot_exists"], json!(false));
    assert_eq!(restored_status["snapshot_valid"], json!(false));
    assert_eq!(restored_status["snapshot_in_sync"], json!(false));
    wait_search(&restored, "Alpha", 1);
    let restored_sync = parse_json(&search_service_raw(&restored, &["--json", "sync"], &[]));
    assert_eq!(restored_sync["document_count"], json!(2));
    let restored_after = parse_json(&search_service_raw(&restored, &["--json", "get"], &[]));
    assert_eq!(restored_after["snapshot_valid"], json!(true));
    assert_eq!(restored_after["snapshot_in_sync"], json!(true));

    // Turning the service off leaves query behavior unchanged.
    let disabled = parse_json(&search_service_raw(
        &core,
        &["--json", "set", "--enabled", "false"],
        &[],
    ));
    assert_eq!(disabled["enabled"], json!(false));
    assert_eq!(disabled["changed"], json!(true));
    let after_disable = parse_json(&search_service_raw(&core, &["--json", "get"], &[]));
    assert_eq!(after_disable["enabled"], json!(false));
    let after = cli_search(&core, "Alpha");
    let after_ids: Vec<String> = after["items"]
        .as_array()
        .expect("after items")
        .iter()
        .map(|item| item["asset_id"].as_str().expect("asset id").to_string())
        .collect();
    assert_eq!(after_ids, baseline_ids);
    assert!(
        after["retrieval"].get("search_service").is_none(),
        "{after}"
    );
}

#[test]
fn cli_help_and_usage_errors_stay_consistent() {
    let start_help = run_raw(&["core", "start", "--help"]);
    assert!(start_help.status.success());
    let start_text = String::from_utf8_lossy(&start_help.stdout);
    for needle in [
        "--data-listen",
        "--admin-listen",
        "SHIORI_ALLOW_REMOTE_BIND=1",
        "loopback",
    ] {
        assert!(
            start_text.contains(needle),
            "missing {needle}: {start_text}"
        );
    }
    for command in ["restart", "upgrade"] {
        let help = run_raw(&["core", command, "--help"]);
        assert!(help.status.success(), "core {command} --help failed");
        let text = String::from_utf8_lossy(&help.stdout);
        assert!(
            text.contains("preserves TCP listeners"),
            "missing listener note: {text}"
        );
        assert!(
            text.contains("SHIORI_ALLOW_REMOTE_BIND=1"),
            "missing remote bind note: {text}"
        );
    }
    let search_help = run_raw(&["search-service", "set", "--help"]);
    assert!(search_help.status.success());
    let search_text = String::from_utf8_lossy(&search_help.stdout);
    for needle in [
        "--enabled <true|false>",
        "--endpoint",
        "--idempotency-key",
        "SHIORI_ALLOW_REMOTE_SEARCH_SERVICE=1",
    ] {
        assert!(
            search_text.contains(needle),
            "missing {needle}: {search_text}"
        );
    }
    let missing = run_raw(&["search-service", "set", "--endpoint", "127.0.0.1:19001"]);
    assert!(!missing.status.success());
    assert_eq!(missing.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(stderr.contains("--enabled"), "{stderr}");
    let tenant_help = run_raw(&["hub", "tenant", "--help"]);
    assert!(tenant_help.status.success());
    let tenant_text = String::from_utf8_lossy(&tenant_help.stdout);
    for needle in ["list", "get", "set-quota"] {
        assert!(
            tenant_text.contains(needle),
            "missing {needle}: {tenant_text}"
        );
    }
    let failover_help = run_raw(&["hub", "library", "failover", "--help"]);
    assert!(failover_help.status.success());
    let failover_text = String::from_utf8_lossy(&failover_help.stdout);
    for needle in [
        "--alias",
        "--library",
        "--runtime-dir",
        "--data-address",
        "--admin-address",
        "--admin-token-file",
        "--timeout-seconds",
    ] {
        assert!(
            failover_text.contains(needle),
            "missing {needle}: {failover_text}"
        );
    }
    let unknown = run_raw(&["hub", "tenant", "not-a-command"]);
    assert!(!unknown.status.success());
    assert_eq!(unknown.status.code(), Some(2));
}
