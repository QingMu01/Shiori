//! Phase 6.2A CLI + hub end-to-end tests: tenant ownership, tenant-scoped
//! search/routing/transfers, quotas, remote TCP transport and host failover.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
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
