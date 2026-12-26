use super::*;

#[allow(unused_imports)]
pub use shiori_testkit::assert::expect_api_error;

pub(crate) fn start_core(library: &Path, runtime: &Path, log: &Path) -> (CoreServer, ApiClient) {
    start_core_env(library, runtime, log, &[])
}

pub(crate) fn start_core_env(
    library: &Path,
    runtime: &Path,
    log: &Path,
    envs: &[(&str, &str)],
) -> (CoreServer, ApiClient) {
    CoreServer::start(
        &shiori_testkit::shiori_core_bin!(),
        library,
        runtime,
        log,
        envs,
    )
}

pub(crate) fn spawn_core_env(
    library: &Path,
    runtime: &Path,
    log: &Path,
    envs: &[(&str, &str)],
) -> CoreServer {
    CoreServer::spawn(
        &shiori_testkit::shiori_core_bin!(),
        library,
        runtime,
        log,
        envs,
    )
}

pub(crate) fn make_workspace() -> (TempDir, PathBuf, PathBuf, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let samples_root = tmp.path().join("samples");
    samples::write_sample_tree(&samples_root).expect("write samples");
    (tmp, library, runtime, log, samples_root)
}

pub(crate) fn issue_session(
    admin: &mut ApiClient,
    subject: &str,
    tier: CapabilityTier,
) -> IssueSessionResult {
    let params = IssueSessionParams {
        principal: PrincipalRef {
            kind: PrincipalKind::Ai,
            id: subject.to_string(),
            display_name: Some(format!("{subject}-display")),
        },
        adapter: "mcp".to_string(),
        client_name: Some(format!("{subject}-client")),
        tier: Some(tier),
        scope: None,
        ttl_seconds: Some(3600),
        quota: None,
    };
    admin.admin_session_issue(&params).expect("issue session")
}

pub(crate) fn wait_job(admin: &mut ApiClient, job_id: &str) -> shiori_api::JobView {
    shiori_testkit::wait::wait_job_terminal(admin, job_id)
}

pub(crate) fn write_solid_png(path: &Path, width: u32, height: u32, pixel: [u8; 4]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
    for chunk in rgba.as_chunks_mut::<4>().0 {
        *chunk = pixel;
    }
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("png header");
        writer.write_image_data(&rgba).expect("png data");
    }
    fs::write(path, output).expect("write png");
}

pub(crate) fn add_root(admin: &mut ApiClient, root: &Path) -> String {
    admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: root.to_string_lossy().into_owned(),
                label: Some("samples".to_string()),
            },
            None,
        )
        .expect("add import root")
        .root
        .root_id
}

pub(crate) fn decode_png_rgba(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let decoder = png::Decoder::new(bytes);
    let mut reader = decoder.read_info().expect("png header");
    let mut buffer = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buffer).expect("png frame");
    assert_eq!(info.color_type, png::ColorType::Rgba);
    assert_eq!(info.bit_depth, png::BitDepth::Eight);
    (
        info.width,
        info.height,
        buffer[..info.buffer_size()].to_vec(),
    )
}

pub(crate) fn pixel_at(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let index = ((y as usize) * (width as usize) + x as usize) * 4;
    [
        rgba[index],
        rgba[index + 1],
        rgba[index + 2],
        rgba[index + 3],
    ]
}

#[derive(serde::Deserialize)]
pub(crate) struct ImportPlanResultValue {
    pub(crate) items: Vec<ImportPlanItemValue>,
}

#[derive(serde::Deserialize)]
pub(crate) struct ImportPlanItemValue {
    pub(crate) ok: bool,
    pub(crate) error: Option<shiori_api::ApiError>,
}

pub(crate) fn walk_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file() {
                files.push(path);
            }
        }
    }
    files
}

pub(crate) fn wait_outbox_drained(library: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let pending: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        if pending == 0 {
            return;
        }
        assert!(Instant::now() < deadline, "outbox did not drain");
        std::thread::sleep(Duration::from_millis(25));
    }
}
