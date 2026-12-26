use super::*;

pub(crate) fn cli_runner() -> CliRunner {
    for_shiori_bin(shiori_testkit::shiori_cli_bin!())
}

pub(crate) fn run_shiori_raw(runtime: &Path, args: &[&str]) -> Output {
    let runtime = runtime.to_string_lossy();
    let mut full: Vec<&str> = vec!["--runtime-dir", runtime.as_ref()];
    full.extend_from_slice(args);
    cli_runner().run(&full)
}

pub(crate) fn run_shiori(runtime: &Path, args: &[&str]) -> Output {
    run_shiori_raw(runtime, args)
}

pub(crate) fn run_json(runtime: &Path, args: &[&str]) -> Value {
    parse_json(&run_shiori(runtime, args))
}

pub(crate) fn failure_text(runtime: &Path, args: &[&str]) -> (i32, String) {
    let output = run_shiori(runtime, args);
    assert!(
        !output.status.success(),
        "expected command to fail: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let code = output.status.code().unwrap_or(-1);
    let mut text = String::from_utf8_lossy(&output.stderr).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stdout));
    (code, text)
}

pub(crate) struct Core {
    pub(crate) runtime: PathBuf,
    pub(crate) stopped: bool,
}

impl Core {
    pub(crate) fn start(base: &Path, name: &str) -> Self {
        let library = base.join(name).join("library");
        let runtime = base.join(name).join("runtime");
        let library_str = library.to_string_lossy().into_owned();
        let output = run_shiori_raw(
            &runtime,
            &["core", "start", "--library", &library_str, "--json"],
        );
        let started = parse_json(&output);
        assert_eq!(started["started"], json!(true), "{started}");
        let _ = library;
        Self {
            runtime,
            stopped: false,
        }
    }

    pub(crate) fn stop(&mut self) {
        if !self.stopped {
            let runtime = self.runtime.to_string_lossy().into_owned();
            let _ = run_shiori_raw(&self.runtime, &["core", "stop", "--json"]);
            let _ = runtime;
            self.stopped = true;
        }
    }

    pub(crate) fn admin(&self) -> ApiClient {
        ApiClient::connect_admin(&self.runtime).expect("admin client")
    }

    pub(crate) fn run_json(&self, args: &[&str]) -> Value {
        run_json(&self.runtime, args)
    }

    pub(crate) fn failure(&self, args: &[&str]) -> (i32, String) {
        failure_text(&self.runtime, args)
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc ^= u32::from(*byte);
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

pub(crate) fn make_png(width: u32, height: u32, seed: u8) -> Vec<u8> {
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
    let mut zlib = vec![0x78, 0x01];
    let mut offset = 0usize;
    while offset < raw.len() {
        let end = (offset + 65535).min(raw.len());
        let slice = &raw[offset..end];
        zlib.push(if end == raw.len() { 1 } else { 0 });
        let len = u16::try_from(slice.len()).expect("chunk fits");
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(slice);
        offset = end;
    }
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

pub(crate) fn grid_spec(fps: f64) -> FrameStructureSpec {
    FrameStructureSpec {
        mode: FrameStructureMode::Grid,
        grid: Some(GridSpec {
            columns: 2,
            rows: 1,
            origin: [0, 0],
            cell: [8, 8],
            gap: [0, 0],
            order: FrameOrder::RowMajor,
        }),
        empty_keys: None,
        frames: None,
        sequences: Some(vec![SequenceSpec {
            name: "default".to_string(),
            frames: vec!["f00".to_string(), "f01".to_string()],
            fps: Some(fps),
            frame_durations_ms: None,
            loop_play: true,
            pivot: None,
        }]),
    }
}

pub(crate) fn add_root(core: &Core, root_path: &Path) -> String {
    core.admin()
        .admin_import_root_add(
            &AddImportRootParams {
                path: root_path.to_string_lossy().into_owned(),
                label: Some("phase6-3".to_string()),
            },
            None,
        )
        .expect("add import root")
        .root
        .root_id
}

pub(crate) struct Imported {
    pub(crate) asset_id: String,
    pub(crate) version_id: String,
}

pub(crate) fn import_asset(
    core: &Core,
    root_id: &str,
    source: &str,
    title: &str,
    frame_structure: Option<FrameStructureSpec>,
) -> Imported {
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
                            summary: Some(format!("{title} summary")),
                            tags: vec!["orig".to_string()],
                            ..MetadataFields::default()
                        }),
                        placement: None,
                        frame_structure,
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
    Imported {
        asset_id: item.asset_id.clone().expect("asset id"),
        version_id: item.version_id.clone().expect("version id"),
    }
}

pub(crate) fn asset_revision(core: &Core, asset_id: &str) -> u64 {
    let result = core
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_id.to_string(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("asset get");
    result.items[0]
        .asset
        .as_ref()
        .expect("asset")
        .metadata_revision
}

pub(crate) fn asset_view(core: &Core, asset_id: &str) -> AssetView {
    let result = core
        .admin()
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_id.to_string(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("asset get");
    result.items[0].asset.clone().expect("asset")
}

pub(crate) fn issue_data(
    core: &Core,
    kind: PrincipalKind,
    principal_id: &str,
    tier: CapabilityTier,
    adapter: &str,
) -> (String, String, ApiClient) {
    let mut admin = core.admin();
    let issued = admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind,
                id: principal_id.to_string(),
                display_name: None,
            },
            adapter: adapter.to_string(),
            client_name: None,
            tier: Some(tier),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue session");
    let client = ApiClient::connect_data(&core.runtime, issued.token.clone()).expect("data client");
    (issued.session.session_id, issued.token, client)
}

pub(crate) fn set_title(client: &mut ApiClient, asset_id: &str, expected: u64, title: &str) {
    client
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: asset_id.to_string(),
                    expected_metadata_revision: expected,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some(title.to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("update title");
}

pub(crate) fn latest_seq(core: &Core) -> u64 {
    core.admin()
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(1),
        })
        .expect("events read")
        .latest_seq
}
