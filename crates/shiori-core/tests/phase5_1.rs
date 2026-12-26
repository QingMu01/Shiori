//! Phase 5.1 integration tests: format adaptation, content units/locations,
//! controlled previews, package export, schema v18 migration and backups.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::content::{MAX_CONTENT_UNITS, MAX_TABLE_COLUMNS};
use tempfile::TempDir;

const TEST_CLOCK: &str = "2026-12-23T12:00:00Z";

fn core_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_shiori-core"))
}

struct CoreProc {
    child: Child,
    runtime: PathBuf,
    log: PathBuf,
    finished: bool,
}

impl CoreProc {
    fn start(
        library: &Path,
        runtime: &Path,
        log: &Path,
        envs: &[(&str, &str)],
    ) -> (Self, ApiClient) {
        let file = File::create(log).expect("create core log");
        let err_file = file.try_clone().expect("clone log file");
        let mut command = Command::new(core_bin());
        command
            .arg("--library")
            .arg(library)
            .arg("--runtime-dir")
            .arg(runtime)
            .stdin(Stdio::null())
            .stdout(Stdio::from(file))
            .stderr(Stdio::from(err_file));
        for (key, value) in envs {
            command.env(key, value);
        }
        let mut proc = Self {
            child: command.spawn().expect("spawn shiori-core"),
            runtime: runtime.to_path_buf(),
            log: log.to_path_buf(),
            finished: false,
        };
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            if let Some(status) = proc.child.try_wait().expect("try_wait") {
                proc.finished = true;
                panic!(
                    "core exited early ({status}); log: {}",
                    fs::read_to_string(&proc.log).unwrap_or_default()
                );
            }
            if let Ok(mut client) = ApiClient::connect_admin(&proc.runtime)
                && client.admin_server_info().is_ok()
            {
                return (proc, client);
            }
            if Instant::now() >= deadline {
                panic!(
                    "core did not become ready; log: {}",
                    fs::read_to_string(&proc.log).unwrap_or_default()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn stop(mut self) {
        if let Ok(mut client) = ApiClient::connect_admin(&self.runtime) {
            let _ = client.admin_shutdown();
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if self.child.try_wait().expect("try_wait").is_some() {
                self.finished = true;
                break;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                self.finished = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for CoreProc {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

struct Workspace {
    _tmp: TempDir,
    library: PathBuf,
    runtime: PathBuf,
    log: PathBuf,
    root: PathBuf,
    envs: Vec<(String, String)>,
    proc: Option<CoreProc>,
    admin: ApiClient,
}

impl Workspace {
    fn start() -> Self {
        Self::start_env(&[])
    }

    fn start_env(extra_envs: &[(&str, &str)]) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let library = tmp.path().join("library");
        let runtime = tmp.path().join("runtime");
        let log = tmp.path().join("core.log");
        let root = tmp.path().join("import-root");
        fs::create_dir_all(&root).expect("import root");
        let mut envs: Vec<(String, String)> = vec![
            ("SHIORI_ALLOW_TEST_FAULTS".to_string(), "1".to_string()),
            (
                "SHIORI_TEST_CLOCK_RFC3339".to_string(),
                TEST_CLOCK.to_string(),
            ),
        ];
        for (key, value) in extra_envs {
            envs.push(((*key).to_string(), (*value).to_string()));
        }
        let borrowed: Vec<(&str, &str)> = envs
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let (proc, admin) = CoreProc::start(&library, &runtime, &log, &borrowed);
        Self {
            _tmp: tmp,
            library,
            runtime,
            log,
            root,
            envs,
            proc: Some(proc),
            admin,
        }
    }

    fn stop(&mut self) {
        if let Some(proc) = self.proc.take() {
            proc.stop();
        }
    }

    fn restart(&mut self) {
        self.stop();
        let borrowed: Vec<(&str, &str)> = self
            .envs
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let (proc, admin) = CoreProc::start(&self.library, &self.runtime, &self.log, &borrowed);
        self.proc = Some(proc);
        self.admin = admin;
    }

    fn write(&self, relative: &str, bytes: &[u8]) {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, bytes).expect("write root file");
    }

    fn add_root(&mut self) -> String {
        let root_path = fs::canonicalize(&self.root)
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| self.root.to_string_lossy().into_owned());
        let existing = self.admin.admin_import_root_list().expect("list roots");
        if let Some(root) = existing
            .roots
            .iter()
            .find(|root| root.path == root_path || root.path == self.root.to_string_lossy())
        {
            return root.root_id.clone();
        }
        self.admin
            .admin_import_root_add(
                &AddImportRootParams {
                    path: self.root.to_string_lossy().into_owned(),
                    label: Some("phase5_1".to_string()),
                },
                None,
            )
            .expect("add root")
            .root
            .root_id
    }

    fn plan(&mut self, items: Vec<ImportManifestItem>) -> ImportPlanResult {
        let root_id = self.add_root();
        self.admin
            .assets_import_plan(
                &ImportPlanParams {
                    root_id: Some(root_id),
                    upload_id: None,
                    manifest: ImportManifest { items },
                    preview_options: None,
                },
                None,
            )
            .expect("plan")
    }

    fn wait_job(&mut self, job_id: &str) -> JobView {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let job = self
                .admin
                .jobs_get(&GetJobParams {
                    job_id: job_id.to_string(),
                })
                .expect("job");
            if job.status.is_terminal() {
                return job;
            }
            if Instant::now() >= deadline {
                panic!("job {job_id} did not finish: {:?}", job.status);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn commit_plan(&mut self, plan: &ImportPlanResult) -> JobView {
        let commit = self
            .admin
            .assets_import_commit(
                &ImportCommitParams {
                    draft_id: plan.draft_id.clone(),
                },
                None,
            )
            .expect("commit");
        self.wait_job(&commit.job_id)
    }

    fn get_asset(&mut self, asset_id: &str) -> AssetView {
        self.admin
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: asset_id.to_string(),
                    version_id: None,
                }],
                include_suggestions: None,
            })
            .expect("assets get")
            .items
            .into_iter()
            .next()
            .expect("item")
            .asset
            .expect("asset")
    }
}

fn item(source: &str) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files: None,
        metadata: None,
        placement: None,
        frame_structure: None,
    }
}

fn item_with_title(source: &str, title: &str) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files: None,
        metadata: Some(MetadataFields {
            title: Some(title.to_string()),
            ..MetadataFields::default()
        }),
        placement: None,
        frame_structure: None,
    }
}

fn item_with_files(source: &str, files: Vec<(&str, &str, &str)>) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files: Some(
            files
                .into_iter()
                .map(|(role, source, name)| FileSpec {
                    role: match role {
                        "texture" => FileRole::Texture,
                        "attachment" => FileRole::Attachment,
                        "skeleton" => FileRole::Skeleton,
                        "atlas_metadata" => FileRole::AtlasMetadata,
                        "manifest" => FileRole::Manifest,
                        "subtitle" => FileRole::Subtitle,
                        "model" => FileRole::Model,
                        "material" => FileRole::Material,
                        "animation" => FileRole::Animation,
                        "motion" => FileRole::Motion,
                        "expression" => FileRole::Expression,
                        _ => FileRole::Other,
                    },
                    source: source.to_string(),
                    name: Some(name.to_string()),
                })
                .collect(),
        ),
        metadata: None,
        placement: None,
        frame_structure: None,
    }
}

fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    assert_eq!(rgba.len(), (width * height * 4) as usize);
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("png header");
        writer.write_image_data(rgba).expect("png data");
    }
    output
}

fn texture_png(width: u32, height: u32) -> Vec<u8> {
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    for (index, chunk) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let x = (index as u32) % width;
        let y = (index as u32) / width;
        chunk[0] = (x * 17 % 256) as u8;
        chunk[1] = (y * 23 % 256) as u8;
        chunk[2] = 128;
        chunk[3] = if (x + y).is_multiple_of(5) { 0 } else { 255 };
    }
    encode_png(width, height, &rgba)
}

// ---------------------------------------------------------------------------
// Minimal stored ZIP writer for synthetic fixtures
// ---------------------------------------------------------------------------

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

struct ZipEntrySpec<'a> {
    name: &'a str,
    data: &'a [u8],
    flags: u16,
    method: u16,
    compressed_size: Option<u32>,
    uncompressed_size: Option<u32>,
    external_attrs: u32,
    version_made_by: u16,
}

impl<'a> ZipEntrySpec<'a> {
    fn file(name: &'a str, data: &'a [u8]) -> Self {
        Self {
            name,
            data,
            flags: 0,
            method: 0,
            compressed_size: None,
            uncompressed_size: None,
            external_attrs: 0,
            version_made_by: 20,
        }
    }
}

fn build_zip(entries: &[ZipEntrySpec<'_>]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let name_bytes = entry.name.as_bytes();
        let crc = crc32(entry.data);
        let compressed_size = entry.compressed_size.unwrap_or(entry.data.len() as u32);
        let uncompressed_size = entry.uncompressed_size.unwrap_or(entry.data.len() as u32);
        let local_offset = out.len() as u32;
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&entry.flags.to_le_bytes());
        out.extend_from_slice(&entry.method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&compressed_size.to_le_bytes());
        out.extend_from_slice(&uncompressed_size.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        if entry.flags & 1 == 0 && entry.method == 0 {
            out.extend_from_slice(entry.data);
        }
        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&entry.version_made_by.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&entry.flags.to_le_bytes());
        central.extend_from_slice(&entry.method.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&compressed_size.to_le_bytes());
        central.extend_from_slice(&uncompressed_size.to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&entry.external_attrs.to_le_bytes());
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
        let _ = index;
    }
    let central_offset = out.len() as u32;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn build_pdf() -> Vec<u8> {
    let objects: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 7 0 R >> >> >>".to_string(),
        "<< /Length 90 >>\nstream\nBT /F1 12 Tf 72 720 Td (AlphaKeyword page one) Tj 0 -20 Td (SharedTerm) Tj ET\nendstream".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 6 0 R /Resources << /Font << /F1 7 0 R >> >> >>".to_string(),
        "<< /Length 88 >>\nstream\nBT /F1 12 Tf 72 720 Td (BetaKeyword page two) Tj 0 -20 Td (SharedTerm) Tj ET\nendstream".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut out = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{}\nendobj\n", index + 1, object).as_bytes());
    }
    let xref_offset = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets {
        out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn which(name: &str) -> bool {
    let file_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).any(|dir| dir.join(&file_name).is_file()))
        .unwrap_or(false)
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let dst_path = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir_recursive(&entry.path(), &dst_path);
        } else {
            fs::copy(entry.path(), dst_path).unwrap();
        }
    }
}

type FrameGeometry = (String, Rect, Option<bool>, Option<Rect>, Option<Point>);

fn expect_api_error<T: std::fmt::Debug>(result: Result<T, ClientError>) -> ApiError {
    match result {
        Ok(value) => panic!("expected API error, got {value:?}"),
        Err(ClientError::Api(error)) => error,
        Err(other) => panic!("expected API error, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Atlas / engine formats
// ---------------------------------------------------------------------------

fn write_atlas_fixtures(ws: &Workspace) {
    let png = texture_png(32, 16);
    ws.write("atlas/hero.png", &png);
    ws.write(
        "atlas/aseprite.json",
        br#"{
          "frames": [
            {"filename":"first.aseprite","frame":{"x":0,"y":0,"w":16,"h":16},"rotated":false,"trimmed":false,"spriteSourceSize":{"x":0,"y":0,"w":16,"h":16},"sourceSize":{"w":16,"h":16},"duration":100,"pivot":{"x":8,"y":8}},
            {"filename":"second.aseprite","frame":{"x":16,"y":0,"w":12,"h":16},"rotated":true,"trimmed":true,"spriteSourceSize":{"x":2,"y":4,"w":16,"h":12},"sourceSize":{"w":18,"h":16},"duration":200,"pivot":{"x":9,"y":8}}
          ],
          "meta": {
            "app":"https://www.aseprite.org/","version":"1.3","image":"hero.png",
            "size":{"w":32,"h":16},
            "frameTags":[{"name":"play","from":0,"to":1,"direction":"forward","repeat":1}]
          }
        }"#,
    );
    ws.write(
        "atlas/texturepacker.json",
        br#"{
          "frames": [
            {"filename":"first.png","frame":{"x":0,"y":0,"w":16,"h":16},"rotated":false,"trimmed":false,"spriteSourceSize":{"x":0,"y":0,"w":16,"h":16},"sourceSize":{"w":16,"h":16},"pivot":{"x":0.5,"y":0.5}},
            {"filename":"second.png","frame":{"x":16,"y":0,"w":12,"h":16},"rotated":true,"trimmed":true,"spriteSourceSize":{"x":2,"y":4,"w":16,"h":12},"sourceSize":{"w":18,"h":16},"pivot":{"x":0.5,"y":0.5}}
          ],
          "meta": {
            "app":"https://www.codeandweb.com/texturepacker","version":"1.0",
            "image":"hero.png","format":"RGBA8888","size":{"w":32,"h":16},"scale":"1"
          }
        }"#,
    );
    ws.write(
        "atlas/libgdx.atlas",
        b"hero.png\nsize: 32, 16\nformat: RGBA8888\nfilter: Nearest, Nearest\nfirst\n  rotate: false\n  xy: 0, 0\n  size: 16, 16\n  orig: 16, 16\n  offset: 0, 0\nsecond\n  rotate: true\n  xy: 16, 0\n  size: 16, 12\n  orig: 18, 16\n  offset: 2, 4\n",
    );
    ws.write("atlas/page1.png", &texture_png(32, 16));
    ws.write("atlas/page2.png", &texture_png(32, 16));
    ws.write(
        "atlas/spine.atlas",
        b"page1.png\nsize: 32, 16\nformat: RGBA8888\nfilter: Nearest, Nearest\nrepeat: none\nreg\n  rotate: false\n  xy: 0, 0\n  size: 16, 16\n  orig: 16, 16\n  offset: 0, 0\nreg\n  rotate: false\n  xy: 16, 0\n  size: 16, 16\n  orig: 16, 16\n  offset: 0, 0\npage2.png\nsize: 32, 16\nformat: RGBA8888\nfilter: Nearest, Nearest\nrepeat: none\nother\n  rotate: false\n  xy: 0, 0\n  size: 16, 16\n  orig: 16, 16\n  offset: 0, 0\n",
    );
}

#[test]
fn atlas_formats_parse_geometry_sequences_and_missing_dependencies() {
    let mut ws = Workspace::start();
    write_atlas_fixtures(&ws);
    let items = vec![
        item_with_files(
            "atlas/aseprite.json",
            vec![("texture", "atlas/hero.png", "hero.png")],
        ),
        item_with_files(
            "atlas/texturepacker.json",
            vec![("texture", "atlas/hero.png", "hero.png")],
        ),
        item_with_files(
            "atlas/libgdx.atlas",
            vec![("texture", "atlas/hero.png", "hero.png")],
        ),
        item_with_files(
            "atlas/spine.atlas",
            vec![
                ("texture", "atlas/page1.png", "page1.png"),
                ("texture", "atlas/page2.png", "page2.png"),
            ],
        ),
        item_with_files("atlas/aseprite.json", vec![]),
        item("atlas/missing-doc.txt"),
        item_with_files(
            "atlas/spine.atlas",
            vec![("texture", "atlas/page1.png", "page1.png")],
        ),
    ];
    ws.write("atlas/missing-doc.txt", b"plain document fallback");
    let plan = ws.plan(items);
    assert_eq!(plan.success_count, 5, "plan: {plan:?}");
    assert_eq!(plan.failure_count, 2);
    let failed = plan.items.iter().find(|item| item.index == 4).unwrap();
    assert!(!failed.ok);
    assert_eq!(
        failed.error.as_ref().unwrap().code,
        ErrorCode::InvalidRequest
    );
    assert_eq!(
        failed
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("missing_dependency")
    );
    let missing_page = plan.items.iter().find(|item| item.index == 6).unwrap();
    assert!(!missing_page.ok);
    assert_eq!(
        missing_page.error.as_ref().unwrap().code,
        ErrorCode::InvalidRequest
    );
    assert_eq!(
        missing_page
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("missing_dependency")
    );
    let job = ws.commit_plan(&plan);
    assert_eq!(job.status, JobStatus::Partial, "job: {job:?}");

    let JobResult::ImportCommit(commit_result) = job.result.expect("job result") else {
        panic!("expected import_commit");
    };
    let ids: Vec<(String, String)> = commit_result
        .items
        .iter()
        .filter_map(|value| Some((value.asset_id.clone()?, value.version_id.clone()?)))
        .collect();
    let aseprite_asset = ws.get_asset(&ids[0].0);
    let tp_asset = ws.get_asset(&ids[1].0);
    let libgdx_asset = ws.get_asset(&ids[2].0);
    let spine_asset = ws.get_asset(&ids[3].0);
    assert_eq!(aseprite_asset.asset_class, AssetClass::FrameSequence);
    assert_eq!(tp_asset.asset_class, AssetClass::FrameSequence);
    assert_eq!(libgdx_asset.asset_class, AssetClass::FrameSequence);
    assert_eq!(spine_asset.asset_class, AssetClass::FrameSequence);

    let frames = |asset: &AssetView| -> Vec<FrameGeometry> {
        asset
            .version
            .frame_map
            .frames
            .iter()
            .map(|frame| {
                (
                    frame.key.clone(),
                    frame.rect,
                    frame.rotated,
                    frame.trim,
                    frame.pivot,
                )
            })
            .collect()
    };
    let ap = frames(&aseprite_asset);
    let tp = frames(&tp_asset);
    let lg = frames(&libgdx_asset);
    assert_eq!(ap.len(), 2);
    assert_eq!(tp.len(), 2);
    assert_eq!(lg.len(), 2);
    assert_eq!(
        ap[0].1,
        Rect {
            x: 0,
            y: 0,
            width: 16,
            height: 16
        }
    );
    assert_eq!(
        ap[1].1,
        Rect {
            x: 16,
            y: 0,
            width: 12,
            height: 16
        }
    );
    assert_eq!(ap[1].2, Some(true));
    assert_eq!(
        ap[1].3,
        Some(Rect {
            x: 2,
            y: 4,
            width: 16,
            height: 12
        })
    );
    assert_eq!(tp[1].1, ap[1].1);
    assert_eq!(tp[1].2, ap[1].2);
    assert_eq!(tp[1].3, ap[1].3);
    assert_eq!(lg[1].1, ap[1].1);
    assert_eq!(lg[1].2, ap[1].2);
    assert_eq!(lg[1].3, ap[1].3);
    assert_eq!(ap[0].4, Some(Point { x: 8, y: 8 }));
    assert_eq!(tp[0].4, Some(Point { x: 8, y: 8 }));
    assert_eq!(ap[1].4, Some(Point { x: 9, y: 8 }));
    assert_eq!(tp[1].4, Some(Point { x: 9, y: 8 }));
    // Play order and frame tags are consistent across formats.
    assert_eq!(aseprite_asset.version.sequences[0].name, "play");
    assert_eq!(
        aseprite_asset.version.sequences[0].frames,
        vec!["first".to_string(), "second".to_string()]
    );
    assert_eq!(
        aseprite_asset.version.sequences[0].frame_durations_ms,
        Some(vec![100, 200])
    );
    assert_eq!(
        tp_asset.version.sequences[0].frames,
        vec!["first".to_string(), "second".to_string()]
    );
    assert_eq!(
        libgdx_asset.version.sequences[0].frames,
        vec!["first".to_string(), "second".to_string()]
    );
    // Multi-page Spine atlas with duplicate region names.
    assert_eq!(spine_asset.version.frame_map.frames.len(), 3);
    let spine_keys: Vec<&str> = spine_asset
        .version
        .frame_map
        .frames
        .iter()
        .map(|frame| frame.key.as_str())
        .collect();
    assert_eq!(spine_keys, vec!["reg", "reg#2", "other"]);
    assert_eq!(
        spine_asset.version.frame_map.frames[2].source_file_ordinal,
        1
    );
    let spine_file_refs: Vec<(FileRole, Option<String>)> = spine_asset
        .version
        .file_refs
        .iter()
        .map(|file_ref| (file_ref.role, file_ref.relative_path.clone()))
        .collect();
    assert!(spine_file_refs.iter().any(
        |(role, path)| *role == FileRole::Texture && path.as_deref() == Some("atlas/page2.png")
    ));
    assert!(
        spine_file_refs
            .iter()
            .any(|(role, path)| *role == FileRole::Primary
                && path.as_deref() == Some("atlas/spine.atlas"))
    );

    // Content queries expose profile and format capability for frame packages.
    let formats = ws.admin.content_formats().expect("formats");
    let format_ids: Vec<&str> = formats
        .formats
        .iter()
        .map(|format| format.format_id.as_str())
        .collect();
    for expected in [
        "aseprite_json",
        "texture_packer_json",
        "libgdx_atlas",
        "spine_atlas",
        "godot_tres",
        "unity_meta",
        "plain_text",
        "markdown",
        "csv",
        "tsv",
        "srt",
        "webvtt",
        "ass",
        "html",
        "svg",
        "pdf",
        "zip",
        "opaque",
    ] {
        assert!(
            format_ids.contains(&expected),
            "missing format {expected}: {format_ids:?}"
        );
    }
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: ids[0].0.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect atlas");
    assert_eq!(inspect.profile.format_id, "aseprite_json");
    assert_eq!(inspect.profile.parse_state, ContentParseState::Parsed);
    assert!(inspect.capability.preview_via.as_deref() == Some("previews.get"));
    assert_eq!(inspect.units_summary.total, 0);
    // Draft previews were built for the atlas frames.
    assert!(
        !plan.items[0]
            .draft
            .as_ref()
            .unwrap()
            .draft_previews
            .is_empty()
    );

    // Frame packages still use previews.get.
    let preview = ws
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id: ids[0].0.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("first".to_string()),
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("atlas frame preview");
    assert_eq!(preview.frames.len(), 1);
    assert_eq!(preview.frames[0].frame_key, "first");
    // content.preview explains that frame packages render through previews.get.
    let content_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: ids[0].0.clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("content preview frame");
    assert_eq!(content_preview.kind, ContentPreviewKind::Unsupported);
    assert_eq!(
        content_preview.capability.preview_via.as_deref(),
        Some("previews.get")
    );

    // Export the spine package as source_files and re-parse the exported files.
    let target = ws._tmp.path().join("export-spine");
    fs::create_dir_all(&target).unwrap();
    let submit = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: target.to_string_lossy().into_owned(),
                relative_dir: Some("bundle".to_string()),
                spec: Some(ExportSpec {
                    mode: Some(ExportMode::SourceFiles),
                    format: Some(ExportFormat::Png),
                    selection: None,
                    timed: None,
                }),
                items: vec![ExportItemRequest {
                    asset_id: ids[3].0.clone(),
                    version_id: Some(ids[3].1.clone()),
                }],
            },
            Some("export-spine"),
        )
        .expect("submit export");
    assert_eq!(submit.processor.id, "shiori-export-package");
    let job = ws.wait_job(&submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "export job: {job:?}");
    let delivery = ws
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .expect("delivery");
    let manifest_json = delivery.manifest_json.expect("manifest");
    let manifest: Value = serde_json::from_str(&manifest_json).expect("manifest json");
    assert_eq!(
        manifest["items"][0]["processor"]["id"],
        json!("shiori-export-package")
    );
    assert_eq!(
        manifest["items"][0]["source_format"]["format_id"],
        json!("spine_atlas")
    );
    let exported_root = target.join("bundle");
    assert_eq!(
        fs::read(exported_root.join("items/0000/source/atlas/page1.png")).unwrap(),
        texture_png(32, 16)
    );
    assert!(
        exported_root
            .join("items/0000/source/atlas/spine.atlas")
            .is_file()
    );
    // Re-import the exported package through a fresh workspace to verify the parser
    // reads the same geometry from the exported files.
    let mut ws2 = Workspace::start();
    let exported_target = target.join("bundle");
    ws2.root = ws2._tmp.path().join("reimport");
    // Copy exported files into ws2 import root.
    copy_dir_recursive(&exported_target.join("items/0000/source"), &ws2.root);
    let items2 = vec![item_with_files(
        "atlas/spine.atlas",
        vec![
            ("texture", "atlas/page1.png", "page1.png"),
            ("texture", "atlas/page2.png", "page2.png"),
        ],
    )];
    let plan2 = ws2.plan(items2);
    assert_eq!(plan2.success_count, 1, "reimport plan: {plan2:?}");
    let job2 = ws2.commit_plan(&plan2);
    assert_eq!(job2.status, JobStatus::Succeeded, "reimport job: {job2:?}");
    let JobResult::ImportCommit(commit2) = job2.result.expect("job2 result") else {
        panic!("expected import_commit");
    };
    let asset_id2 = commit2.items[0].asset_id.clone().unwrap();
    let asset2 = ws2.get_asset(&asset_id2);
    assert_eq!(asset2.version.frame_map.frames.len(), 3);
    assert_eq!(
        spine_asset.version.frame_map.frames[1].rect,
        asset2.version.frame_map.frames[1].rect
    );
    ws.stop();
}

// ---------------------------------------------------------------------------
// Engine descriptions
// ---------------------------------------------------------------------------

#[test]
fn godot_and_unity_descriptions_parse_dependencies_and_reparse_on_replace() {
    let mut ws = Workspace::start();
    ws.write("engine/hero.png", &texture_png(32, 16));
    ws.write(
        "engine/hero.tres",
        br#"[gd_resource type="SpriteFrames" load_steps=5 format=3]

[ext_resource type="Texture2D" path="res://res/hero.png" id="1_tex"]

[sub_resource type="AtlasTexture" id="AtlasTexture_1"]
atlas = ExtResource("1_tex")
region = Rect2(0, 0, 16, 16)

[sub_resource type="AtlasTexture" id="AtlasTexture_2"]
atlas = ExtResource("1_tex")
region = Rect2(16, 0, 16, 16)

[resource]
animations = [{
"frames": [{
"duration": 1.0,
"texture": SubResource("AtlasTexture_1")
}, {
"duration": 1.0,
"texture": SubResource("AtlasTexture_2")
}],
"loop": false,
"name": &"walk",
"speed": 10.0
}, {
"frames": [{
"duration": 2.0,
"texture": SubResource("AtlasTexture_1")
}],
"loop": true,
"name": &"idle",
"speed": 5.0
}]
"#,
    );
    ws.write("engine/unity.png", &texture_png(64, 64));
    ws.write(
        "engine/unity.png.meta",
        br#"fileFormatVersion: 2
guid: 0123456789abcdef0123456789abcdef
TextureImporter:
  spriteMode: 2
  spritePixelsToUnits: 100
  spriteSheet:
    serializedVersion: 2
    sprites:
    - serializedVersion: 2
      name: hero_0
      rect:
        serializedVersion: 2
        x: 0
        y: 0
        width: 16
        height: 16
      alignment: 0
      pivot: {x: 0.5, y: 0.5}
    - serializedVersion: 2
      name: hero_1
      rect:
        serializedVersion: 2
        x: 16
        y: 0
        width: 16
        height: 16
      alignment: 0
      pivot: {x: 0.5, y: 0.5}
"#,
    );
    let plan = ws.plan(vec![
        item_with_files(
            "engine/hero.tres",
            vec![("texture", "engine/hero.png", "res/hero.png")],
        ),
        item_with_files(
            "engine/unity.png.meta",
            vec![("texture", "engine/unity.png", "unity.png")],
        ),
        item_with_files("engine/hero.tres", vec![]),
    ]);
    assert_eq!(plan.success_count, 2, "plan: {plan:?}");
    assert_eq!(plan.failure_count, 1);
    assert_eq!(
        plan.items[2].error.as_ref().unwrap().details["reason"],
        json!("missing_dependency")
    );
    let job = ws.commit_plan(&plan);
    assert_eq!(job.status, JobStatus::Partial, "job: {job:?}");
    let JobResult::ImportCommit(commit_result) = job.result.expect("job result") else {
        panic!("expected import_commit");
    };
    let items = &commit_result.items;
    let godot_asset = ws.get_asset(items[0].asset_id.as_deref().unwrap());
    let unity_asset = ws.get_asset(items[1].asset_id.as_deref().unwrap());
    assert_eq!(godot_asset.version.frame_map.frames.len(), 2);
    assert_eq!(godot_asset.version.sequences.len(), 2);
    let walk = godot_asset
        .version
        .sequences
        .iter()
        .find(|seq| seq.name == "walk")
        .unwrap();
    assert_eq!(walk.frames.len(), 2);
    assert!(!walk.loop_play);
    assert_eq!(walk.frame_durations_ms, Some(vec![100, 100]));
    let idle = godot_asset
        .version
        .sequences
        .iter()
        .find(|seq| seq.name == "idle")
        .unwrap();
    assert!(idle.loop_play);
    assert_eq!(idle.frame_durations_ms, Some(vec![400]));
    assert_eq!(
        godot_asset.version.file_refs[0].relative_path.as_deref(),
        Some("engine/hero.tres")
    );
    assert_eq!(unity_asset.version.frame_map.frames.len(), 2);
    assert_eq!(unity_asset.version.frame_map.frames[0].key, "hero_0");
    assert_eq!(
        unity_asset.version.frame_map.frames[0].rect,
        Rect {
            x: 0,
            y: 48,
            width: 16,
            height: 16
        }
    );
    assert_eq!(unity_asset.version.frame_map.frames[1].rect.x, 16);
    assert_eq!(
        unity_asset.version.frame_map.frames[0].pivot,
        Some(Point { x: 8, y: 8 })
    );
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: items[0].asset_id.clone().unwrap(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect godot");
    assert_eq!(inspect.profile.format_id, "godot_tres");
    assert_eq!(inspect.profile.parse_state, ContentParseState::Parsed);

    // Replace the Godot package with a new texture/region; content profile must
    // be re-parsed and the old version content derived rows cleaned.
    ws.write("engine/hero2.png", &texture_png(64, 32));
    ws.write(
        "engine/hero2.tres",
        br#"[gd_resource type="AtlasTexture" load_steps=2 format=3]

[ext_resource type="Texture2D" path="res://res/hero2.png" id="1_tex"]

[resource]
atlas = ExtResource("1_tex")
region = Rect2(0, 0, 24, 24)
"#,
    );
    let old_version_id = items[0].version_id.clone().unwrap();
    let replace_root_id = ws.add_root();
    let replaced = ws
        .admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: items[0].asset_id.clone().unwrap(),
                expected_version: old_version_id.clone(),
                root_id: Some(replace_root_id),
                upload_id: None,
                source: "engine/hero2.tres".to_string(),
                files: Some(vec![FileSpec {
                    role: FileRole::Texture,
                    source: "engine/hero2.png".to_string(),
                    name: Some("res/hero2.png".to_string()),
                }]),
                frame_structure: None,
                reuse_frame_structure: None,
                dry_run: None,
            },
            Some("replace-godot"),
        )
        .expect("replace godot");
    assert!(replaced.applied);
    let new_version_id = replaced.current_version_id.clone();
    assert_eq!(replaced.version.as_ref().unwrap().frame_map.frames.len(), 1);
    let conn = Connection::open(ws.library.join("catalog.db")).unwrap();
    let old_profile: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM content_profiles WHERE version_id = ?1",
            rusqlite::params![old_version_id],
            |row| row.get(0),
        )
        .unwrap();
    let new_profile: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM content_profiles WHERE version_id = ?1",
            rusqlite::params![new_version_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(old_profile, 0);
    assert_eq!(new_profile, 1);
    let inspect_new = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: items[0].asset_id.clone().unwrap(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect replaced");
    assert_eq!(inspect_new.profile.format_id, "godot_tres");
    assert_eq!(inspect_new.profile.subtype.as_deref(), Some("godot_tres"));
    assert_eq!(inspect_new.units_summary.total, 0);
    ws.stop();
}

// ---------------------------------------------------------------------------
// Text, table, subtitle, HTML/SVG documents and search locations
// ---------------------------------------------------------------------------

#[test]
fn documents_tables_subtitles_locations_search_and_acl() {
    let mut ws = Workspace::start();
    ws.write(
        "docs/notes.md",
        b"# Title Heading\n\nFirst paragraph alpha here.\n\nSecond paragraph has beta.\n",
    );
    ws.write(
        "docs/data.csv",
        b"name,word\r\nA,alpha\r\nB,beta\r\nalpha,gamma\r\n",
    );
    let mut utf16 = vec![0xFF, 0xFE];
    for unit in "Hello 世界".encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    ws.write("docs/utf16.txt", &utf16);
    ws.write(
        "docs/subs.srt",
        b"1\n00:00:01,000 --> 00:00:02,000\nalpha first cue\n\n2\n00:00:05,000 --> 00:00:06,500\nalpha second cue\n",
    );
    ws.write(
        "docs/subs.vtt",
        b"WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nvtt alpha\n",
    );
    ws.write(
        "docs/subs.ass",
        b"[Script Info]\nTitle: test\n\n[Events]\nFormat: Layer, Start, End, Style, Actor, Text\nDialogue: 0,0:00:01.00,0:00:03.00,Default,Narrator,{\\b1}ass alpha\n",
    );
    ws.write(
        "docs/page.html",
        b"<html><head><script>evil()</script></head><body><h1>Hello Heading</h1><p>Hello Static <b>World</b></p><a href=\"https://example.com\" onclick=\"bad()\">Link Text</a><img src=\"x.png\"></body></html>",
    );
    ws.write(
        "docs/vector.svg",
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"><title>Vector Title</title><script>alert(1)</script><text x=\"1.5\" y=\"2\" onclick=\"x()\">Vector Text</text><a href=\"https://example.com\"><text>Link Text</text></a><desc>Vector Desc</desc></svg>",
    );

    let plan = ws.plan(vec![
        item("docs/notes.md"),
        item("docs/data.csv"),
        item("docs/utf16.txt"),
        item("docs/subs.srt"),
        item("docs/subs.vtt"),
        item("docs/subs.ass"),
        item("docs/page.html"),
        item("docs/vector.svg"),
    ]);
    assert_eq!(plan.success_count, 8, "plan: {plan:?}");
    let job = ws.commit_plan(&plan);
    assert_eq!(job.status, JobStatus::Succeeded, "job: {job:?}");
    let JobResult::ImportCommit(commit) = job.result.expect("result") else {
        panic!("expected import commit");
    };
    let id = |index: usize| commit.items[index].asset_id.clone().unwrap();
    let version = |index: usize| commit.items[index].version_id.clone().unwrap();

    let md = ws.get_asset(&id(0));
    assert_eq!(md.asset_class, AssetClass::Document);
    assert_eq!(md.version.frame_map.mode, FrameStructureMode::None);
    assert_eq!(md.version.frame_structure_summary.slot_count, 0);
    let md_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: id(0),
            version_id: None,
            include_units: Some(true),
            units_limit: Some(2),
            units_cursor: None,
        })
        .expect("inspect md");
    assert_eq!(md_inspect.profile.format_id, "markdown");
    assert_eq!(md_inspect.profile.parse_state, ContentParseState::Parsed);
    assert_eq!(md_inspect.units_summary.total, 3);
    assert_eq!(md_inspect.units_summary.kinds.get("heading"), Some(&1));
    let page1 = md_inspect.units.as_ref().expect("units page");
    assert_eq!(page1.items.len(), 2);
    assert!(page1.has_more);
    let cursor = page1.next_cursor.clone().expect("cursor");
    let page2 = ws
        .admin
        .content_units(&ContentUnitsParams {
            asset_id: id(0),
            version_id: None,
            kind: None,
            limit: Some(2),
            cursor: Some(cursor),
        })
        .expect("units page2");
    assert_eq!(page2.items.len(), 1);
    assert!(!page2.has_more);
    // Locators include heading/paragraph structure; segmented reading on a unit.
    let heading = md_inspect.units.as_ref().unwrap().items[0].clone();
    assert_eq!(heading.kind, "heading");
    assert_eq!(heading.locator["line_start"], json!(1));
    assert_eq!(heading.locator["line_end"], json!(1));
    assert!(heading.locator.get("line").is_none());
    let paragraph = md_inspect.units.as_ref().unwrap().items[1].clone();
    assert_eq!(paragraph.kind, "paragraph");
    assert_eq!(paragraph.locator["kind"], json!("paragraph"));
    let read = ws
        .admin
        .content_read_unit(&ContentReadUnitParams {
            asset_id: id(0),
            version_id: None,
            unit_id: paragraph.unit_id.clone(),
            offset: Some(0),
            max_chars: Some(5),
        })
        .expect("read unit");
    assert_eq!(read.chars_returned, 5);
    assert!(read.truncated);
    assert_eq!(read.text, "First");
    let read_rest = ws
        .admin
        .content_read_unit(&ContentReadUnitParams {
            asset_id: id(0),
            version_id: None,
            unit_id: paragraph.unit_id.clone(),
            offset: Some(5),
            max_chars: Some(100),
        })
        .expect("read rest");
    assert!(!read_rest.truncated);
    assert!(read_rest.text.starts_with(" paragraph alpha"));
    let bad_read = expect_api_error(ws.admin.content_read_unit(&ContentReadUnitParams {
        asset_id: id(0),
        version_id: None,
        unit_id: paragraph.unit_id.clone(),
        offset: Some(100000),
        max_chars: None,
    }));
    assert_eq!(bad_read.code, ErrorCode::InvalidRequest);
    let md_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: id(0),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: Some(64),
            limit: Some(10),
            ..Default::default()
        })
        .expect("md preview");
    assert_eq!(md_preview.kind, ContentPreviewKind::DocumentText);
    assert!(!md_preview.blocks.is_empty());
    assert!(
        md_preview
            .blocks
            .iter()
            .all(|block| !block.text.contains("<script"))
    );

    // CSV cells: alpha appears in two different cells with stable locators.
    let csv_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: id(1),
            version_id: None,
            include_units: Some(true),
            units_limit: Some(50),
            units_cursor: None,
        })
        .expect("inspect csv");
    assert_eq!(csv_inspect.profile.format_id, "csv");
    let alpha_units: Vec<&ContentUnitView> = csv_inspect
        .units
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|unit| unit.text_preview.as_deref() == Some("alpha"))
        .collect();
    assert_eq!(alpha_units.len(), 2);
    assert_eq!(alpha_units[0].locator["cell"], json!("B2"));
    assert_eq!(alpha_units[1].locator["cell"], json!("A4"));
    let csv_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: id(1),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("csv preview");
    assert_eq!(csv_preview.kind, ContentPreviewKind::Table);
    assert_eq!(csv_preview.sheets[0].rows[1], vec!["A", "alpha"]);
    assert_eq!(csv_preview.sheets[0].columns, 2);

    // UTF-16 text decoded.
    let utf16_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: id(2),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect utf16");
    assert_eq!(utf16_inspect.profile.format_id, "plain_text");
    assert_eq!(
        utf16_inspect.units.unwrap().items[0]
            .text_preview
            .as_deref(),
        Some("Hello 世界")
    );

    // Subtitles: cues carry time locators and preview filters by time_ms.
    let srt_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: id(3),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect srt");
    assert_eq!(srt_inspect.profile.format_id, "srt");
    let units = srt_inspect.units.unwrap().items;
    assert_eq!(units.len(), 2);
    assert_eq!(units[0].locator["start_ms"], json!(1000));
    assert_eq!(units[1].locator["start_ms"], json!(5000));
    let srt_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: id(3),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: Some(1500),
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("srt preview");
    assert_eq!(srt_preview.kind, ContentPreviewKind::Subtitles);
    assert_eq!(srt_preview.cues.len(), 1);
    assert_eq!(srt_preview.cues[0].start_ms, 1000);
    assert!(srt_preview.cues[0].text.contains("alpha first"));
    assert!(!srt_preview.truncated);
    let vtt_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: id(4),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect vtt");
    assert_eq!(vtt_inspect.profile.format_id, "webvtt");
    assert_eq!(
        vtt_inspect.units.unwrap().items[0].locator["start_ms"],
        json!(1000)
    );
    let ass_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: id(5),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect ass");
    assert_eq!(ass_inspect.profile.format_id, "ass");
    assert_eq!(
        ass_inspect.units.unwrap().items[0].text_preview.as_deref(),
        Some("ass alpha")
    );

    // HTML / SVG static text only, active content stripped.
    let html_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: id(6),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect html");
    let html_units = html_inspect.units.unwrap();
    let html_texts: Vec<&str> = html_units
        .items
        .iter()
        .filter_map(|unit| unit.text_preview.as_deref())
        .collect();
    assert!(html_texts.contains(&"Hello Heading"));
    assert!(html_texts.contains(&"Hello Static World"));
    assert!(html_texts.contains(&"Link Text"));
    for forbidden in ["evil", "bad()", "https://", "<script"] {
        assert!(
            html_units.items.iter().all(|unit| !unit
                .text_preview
                .as_deref()
                .unwrap_or("")
                .contains(forbidden)
                && !unit.locator.to_string().contains(forbidden)),
            "HTML leaked {forbidden}"
        );
    }
    let html_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: id(6),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("html preview");
    assert!(
        html_preview
            .blocks
            .iter()
            .all(|block| !block.text.contains("evil") && !block.text.contains("<script"))
    );
    let svg_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: id(7),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect svg");
    let svg_units = svg_inspect.units.unwrap();
    let svg_texts: Vec<&str> = svg_units
        .items
        .iter()
        .filter_map(|unit| unit.text_preview.as_deref())
        .collect();
    assert!(svg_texts.contains(&"Vector Title"));
    assert!(svg_texts.contains(&"Vector Text"));
    assert!(svg_texts.contains(&"Vector Desc"));
    for forbidden in ["alert", "https://", "onclick", "<script"] {
        assert!(
            svg_units.items.iter().all(|unit| !unit
                .text_preview
                .as_deref()
                .unwrap_or("")
                .contains(forbidden)),
            "SVG leaked {forbidden}"
        );
    }

    // Search "alpha" on CSV returns both cell locations; SRT returns both cues.
    let csv_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("alpha".to_string()),
            filters: SearchFilters {
                format_id: Some("csv".to_string()),
                ..SearchFilters::default()
            },
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("csv search");
    assert_eq!(csv_search.items.len(), 1, "csv search: {csv_search:?}");
    let card = &csv_search.items[0];
    let locations = card.content_locations.as_ref().expect("csv locations");
    assert_eq!(locations.len(), 2);
    assert_eq!(locations[0].locator["cell"], json!("B2"));
    assert_eq!(locations[1].locator["cell"], json!("A4"));
    assert!(
        locations
            .iter()
            .all(|location| location.snippet.contains("alpha"))
    );
    assert!(
        card.reasons
            .iter()
            .any(|reason| reason.kind == HitReasonKind::Content)
    );
    let srt_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("alpha".to_string()),
            filters: SearchFilters {
                format_id: Some("srt".to_string()),
                ..SearchFilters::default()
            },
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("srt search");
    assert_eq!(srt_search.items.len(), 1);
    let srt_locs = srt_search.items[0].content_locations.as_ref().unwrap();
    assert_eq!(srt_locs.len(), 2);
    let starts: Vec<i64> = srt_locs
        .iter()
        .map(|loc| loc.locator["start_ms"].as_i64().unwrap())
        .collect();
    assert_eq!(starts, vec![1000, 5000]);
    // Format filters and facets support new asset classes and format identity.
    let structured = ws
        .admin
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters {
                asset_class: Some(AssetClass::Document),
                format_subtype: Some("csv".to_string()),
                ..SearchFilters::default()
            },
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("structured search");
    assert_eq!(structured.items.len(), 1);
    assert_eq!(structured.items[0].asset_id, id(1));
    let facets = ws
        .admin
        .facets_list(&FacetsListParams {
            filters: Some(SearchFilters {
                asset_class: Some(AssetClass::Document),
                ..SearchFilters::default()
            }),
            fields: Some(vec![
                "asset_class".to_string(),
                "format_id".to_string(),
                "format_subtype".to_string(),
                "transparent".to_string(),
                "has_alpha_channel".to_string(),
            ]),
        })
        .expect("facets");
    let format_facet = facets
        .fields
        .iter()
        .find(|field| field.name == "format_id")
        .unwrap();
    assert!(format_facet.values.iter().any(|value| value.value == "csv"));
    assert!(format_facet.values.iter().any(|value| value.value == "srt"));
    for name in ["transparent", "has_alpha_channel"] {
        let field = facets
            .fields
            .iter()
            .find(|field| field.name == name)
            .unwrap();
        assert!(field.values.is_empty(), "{name}: {field:?}");
        assert_eq!(field.unknown_count, 8, "{name}: {field:?}");
    }
    // Frame-only filters must not match non-frame documents via fake zero facts.
    let no_match = ws
        .admin
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters {
                slot_count: Some(1),
                ..SearchFilters::default()
            },
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("slot count filter");
    assert!(no_match.items.is_empty());
    let no_transparent = ws
        .admin
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters {
                transparent: Some(false),
                asset_class: Some(AssetClass::Document),
                ..SearchFilters::default()
            },
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("transparent filter");
    assert!(no_transparent.items.is_empty());

    // Independent access rule hides the markdown document from another principal.
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "hidden-agent".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![id(1)]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            Some("acl-csv"),
        )
        .expect("set rule");
    let opened = ApiClient::open_session(
        &ws.runtime,
        &OpenSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "hidden-agent".to_string(),
                display_name: None,
            },
            adapter: "test".to_string(),
            client_name: None,
        },
    )
    .expect("open ai session");
    let mut ai = ApiClient::connect_data(&ws.runtime, opened.token).expect("connect ai");
    let hidden_error = expect_api_error(ai.content_inspect(&ContentInspectParams {
        asset_id: id(0),
        version_id: None,
        include_units: None,
        units_limit: None,
        units_cursor: None,
    }));
    assert_eq!(hidden_error.code, ErrorCode::NotFound);
    assert!(
        expect_api_error(ai.content_units(&ContentUnitsParams {
            asset_id: id(0),
            version_id: None,
            kind: None,
            limit: None,
            cursor: None,
        }))
        .code
            == ErrorCode::NotFound
    );
    assert!(
        expect_api_error(ai.content_preview(&ContentPreviewParams {
            asset_id: id(0),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        }))
        .code
            == ErrorCode::NotFound
    );
    let allowed = ai
        .content_inspect(&ContentInspectParams {
            asset_id: id(1),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("allowed inspect");
    assert_eq!(allowed.profile.format_id, "csv");
    let ai_search = ai
        .assets_search(&SearchParams {
            query: Some("alpha".to_string()),
            filters: SearchFilters::default(),
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("ai search");
    assert_eq!(ai_search.items.len(), 1);
    assert_eq!(ai_search.items[0].asset_id, id(1));
    // Version parameter stays scoped to the asset.
    let wrong_version = expect_api_error(ai.content_inspect(&ContentInspectParams {
        asset_id: id(1),
        version_id: Some(version(0)),
        include_units: None,
        units_limit: None,
        units_cursor: None,
    }));
    assert_eq!(wrong_version.code, ErrorCode::NotFound);
    ws.stop();
}

// ---------------------------------------------------------------------------
// PDF, ZIP, opaque formats, tool-missing degradation and limits
// ---------------------------------------------------------------------------

#[test]
fn pdf_zip_opaque_formats_limits_and_tool_missing() {
    let mut ws = Workspace::start();
    ws.write("bundle/doc.pdf", &build_pdf());
    ws.write(
        "bundle/encrypted.pdf",
        b"%PDF-1.4\n1 0 obj << /Encrypt 2 0 R >> endobj\n%%EOF\n",
    );
    ws.write("bundle/old.pdf", b"%PDF-1.2\n%%EOF\n");
    ws.write(
        "bundle/archive.zip",
        &build_zip(&[
            ZipEntrySpec::file("folder/note.txt", b"zip keyword inside archive"),
            ZipEntrySpec::file("image.bin", &[0, 1, 2, 3, 4]),
        ]),
    );
    let mut traversal = ZipEntrySpec::file("../escape.txt", b"x");
    traversal.name = "../escape.txt";
    ws.write("bundle/traversal.zip", &build_zip(&[traversal]));
    let mut symlink = ZipEntrySpec::file("link", b"target");
    symlink.version_made_by = (3u16 << 8) | 20;
    symlink.external_attrs = 0o120777 << 16;
    ws.write("bundle/symlink.zip", &build_zip(&[symlink]));
    let mut encrypted = ZipEntrySpec::file("secret.txt", b"data");
    encrypted.flags = 1;
    ws.write("bundle/encrypted.zip", &build_zip(&[encrypted]));
    ws.write(
        "bundle/nested.zip",
        &build_zip(&[ZipEntrySpec::file("inner.zip", b"PK\x03\x04nested")]),
    );
    let mut bomb = ZipEntrySpec::file("huge.txt", b"small");
    bomb.method = 8;
    bomb.compressed_size = Some(10);
    bomb.uncompressed_size = Some(100_000);
    ws.write("bundle/bomb.zip", &build_zip(&[bomb]));
    ws.write("bundle/corrupt.zip", b"PK\x03\x04not really a zip");
    ws.write(
        "bundle/unknown.bin",
        &[0u8, 159, 146, 150, 0, 255, 1, 2, 3, 4],
    );

    let plan = ws.plan(vec![
        item("bundle/doc.pdf"),
        item("bundle/encrypted.pdf"),
        item("bundle/old.pdf"),
        item("bundle/archive.zip"),
        item("bundle/traversal.zip"),
        item("bundle/symlink.zip"),
        item("bundle/encrypted.zip"),
        item("bundle/nested.zip"),
        item("bundle/bomb.zip"),
        item("bundle/corrupt.zip"),
        item("bundle/unknown.bin"),
    ]);
    assert_eq!(plan.success_count, 3, "plan: {plan:?}");
    assert_eq!(plan.failure_count, 8);
    let failure_reason = |index: usize| -> String {
        plan.items[index].error.as_ref().unwrap().details["reason"]
            .as_str()
            .unwrap_or("")
            .to_string()
    };
    assert_eq!(failure_reason(1), "encrypted_pdf");
    assert_eq!(
        plan.items[2].error.as_ref().unwrap().code,
        ErrorCode::UnsupportedType
    );
    assert_eq!(failure_reason(2), "unsupported_format_version");
    assert_eq!(failure_reason(4), "zip_path_traversal");
    assert_eq!(failure_reason(5), "zip_unsafe_entry");
    assert_eq!(failure_reason(6), "encrypted_zip");
    assert_eq!(failure_reason(7), "nested_archive");
    assert_eq!(
        plan.items[8].error.as_ref().unwrap().details["reason"],
        json!("content_limit_exceeded")
    );
    assert_eq!(failure_reason(9), "invalid_zip");
    let job = ws.commit_plan(&plan);
    assert_eq!(job.status, JobStatus::Partial, "job: {job:?}");
    let JobResult::ImportCommit(commit) = job.result.expect("result") else {
        panic!("expected import commit");
    };
    let ok_ids: Vec<(String, String)> = commit
        .items
        .iter()
        .filter_map(|item| {
            if item.ok {
                Some((item.asset_id.clone()?, item.version_id.clone()?))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(ok_ids.len(), 3);
    // PDF (or tool_missing when pdftotext is not installed).
    let pdf_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: ok_ids[0].0.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect pdf");
    if which("pdftotext") {
        assert_eq!(pdf_inspect.profile.parse_state, ContentParseState::Parsed);
        assert_eq!(pdf_inspect.profile.format_id, "pdf");
        assert_eq!(pdf_inspect.units_summary.total, 2);
        let units = pdf_inspect.units.as_ref().unwrap();
        assert_eq!(units.items[0].locator["page"], json!(1));
        assert_eq!(units.items[1].locator["page"], json!(2));
        let pdf_search = ws
            .admin
            .assets_search(&SearchParams {
                query: Some("SharedTerm".to_string()),
                filters: SearchFilters {
                    format_id: Some("pdf".to_string()),
                    ..SearchFilters::default()
                },
                limit: None,
                cursor: None,
                preview: None,
                result_level: None,
            })
            .expect("pdf search");
        assert_eq!(pdf_search.items.len(), 1, "pdf search: {pdf_search:?}");
        let locations = pdf_search.items[0].content_locations.as_ref().unwrap();
        assert_eq!(locations.len(), 2);
        assert_eq!(locations[0].locator["page"], json!(1));
        assert_eq!(locations[1].locator["page"], json!(2));
    } else {
        assert_eq!(
            pdf_inspect.profile.parse_state,
            ContentParseState::ToolMissing
        );
        assert_eq!(
            pdf_inspect.profile.preview_state,
            ContentPreviewState::ToolMissing
        );
        assert_eq!(pdf_inspect.units_summary.total, 0);
        assert!(
            pdf_inspect
                .profile
                .warnings
                .iter()
                .any(|w| w.code == "tool_missing")
        );
    }
    // ZIP entries and text units (or tool_missing with entry listing intact).
    let zip_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: ok_ids[1].0.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect zip");
    assert_eq!(zip_inspect.profile.format_id, "zip");
    assert_eq!(zip_inspect.units_summary.total, 2);
    if which("unzip") {
        assert_eq!(zip_inspect.profile.parse_state, ContentParseState::Parsed);
        let units = zip_inspect.units.as_ref().unwrap();
        assert_eq!(
            units.items[0].text_preview.as_deref(),
            Some("zip keyword inside archive")
        );
        let zip_search = ws
            .admin
            .assets_search(&SearchParams {
                query: Some("keyword".to_string()),
                filters: SearchFilters {
                    format_id: Some("zip".to_string()),
                    ..SearchFilters::default()
                },
                limit: None,
                cursor: None,
                preview: None,
                result_level: None,
            })
            .expect("zip search");
        assert_eq!(zip_search.items.len(), 1, "zip search: {zip_search:?}");
        let locations = zip_search.items[0].content_locations.as_ref().unwrap();
        assert_eq!(locations.len(), 1);
        assert_eq!(locations[0].locator["path"], json!("folder/note.txt"));
    } else {
        assert_eq!(
            zip_inspect.profile.parse_state,
            ContentParseState::ToolMissing
        );
        assert!(
            zip_inspect
                .units
                .as_ref()
                .unwrap()
                .items
                .iter()
                .all(|unit| unit.text_preview.is_none())
        );
    }
    let zip_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: ok_ids[1].0.clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("zip preview");
    assert_eq!(zip_preview.kind, ContentPreviewKind::ArchiveEntries);
    assert_eq!(zip_preview.entries.len(), 2);
    assert_eq!(zip_preview.entries[0].path, "folder/note.txt");
    assert!(!zip_preview.entries[1].directory);
    // Opaque unknown format: stored, capability info, raw read and package export.
    let opaque = ws.get_asset(&ok_ids[2].0);
    assert_eq!(opaque.asset_class, AssetClass::Opaque);
    let opaque_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: ok_ids[2].0.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect opaque");
    assert_eq!(
        opaque_inspect.profile.parse_state,
        ContentParseState::Unsupported
    );
    assert!(!opaque_inspect.capability.supported);
    assert!(!opaque_inspect.capability.message.is_empty());
    let opaque_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: ok_ids[2].0.clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("opaque preview");
    assert_eq!(opaque_preview.kind, ContentPreviewKind::Unsupported);
    let raw = ws
        .admin
        .content_read(&ContentReadParams {
            asset_id: ok_ids[2].0.clone(),
            version_id: None,
            file_role: None,
            ordinal: None,
            offset: None,
            max_bytes: None,
        })
        .expect("content read opaque");
    assert_eq!(raw.mime, "application/octet-stream");
    let target = ws._tmp.path().join("export-opaque");
    fs::create_dir_all(&target).unwrap();
    let submit = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: target.to_string_lossy().into_owned(),
                relative_dir: None,
                spec: Some(ExportSpec {
                    mode: Some(ExportMode::SourceFiles),
                    format: None,
                    selection: None,
                    timed: None,
                }),
                items: vec![ExportItemRequest {
                    asset_id: ok_ids[2].0.clone(),
                    version_id: None,
                }],
            },
            Some("export-opaque"),
        )
        .expect("export opaque");
    let export_job = ws.wait_job(&submit.job_id);
    assert_eq!(
        export_job.status,
        JobStatus::Succeeded,
        "export: {export_job:?}"
    );
    let exported = target.join(submit.target_path.rsplit('/').next().unwrap());
    let exported_dir = target.join(format!("shiori-export-{}", submit.delivery_id));
    let _ = exported;
    let exported_root = if exported_dir.exists() {
        exported_dir
    } else {
        PathBuf::from(&submit.target_path)
    };
    let delivery = ws
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .expect("opaque delivery");
    let manifest: Value =
        serde_json::from_str(&delivery.manifest_json.expect("opaque manifest")).unwrap();
    assert_eq!(
        manifest["items"][0]["source"]["asset_class"],
        json!("opaque")
    );
    assert_eq!(
        fs::read(exported_root.join("items/0000/source/bundle/unknown.bin")).unwrap(),
        [0u8, 159, 146, 150, 0, 255, 1, 2, 3, 4]
    );
    // save_as refuses non-frame assets with explicit capability details.
    let save_error = expect_api_error(ws.admin.assets_save_as(
        &SaveAsParams {
            asset_id: ok_ids[2].0.clone(),
            version_id: None,
            selection: None,
            placement: None,
            metadata: None,
            delivery_id: None,
            delivery_item_index: None,
        },
        Some("save-as-doc"),
    ));
    assert_eq!(save_error.code, ErrorCode::UnsupportedType);
    assert_eq!(
        save_error.details["reason"],
        json!("unsupported_asset_class")
    );
    assert!(save_error.details.contains_key("capability"));
    // frames-mode export refuses non-frame assets as well.
    let frames_error = expect_api_error(ws.admin.assets_export(
        &ExportParams {
            target_dir: target.to_string_lossy().into_owned(),
            relative_dir: Some("frames-target".to_string()),
            spec: Some(ExportSpec {
                mode: Some(ExportMode::Frames),
                format: None,
                selection: None,
                timed: None,
            }),
            items: vec![ExportItemRequest {
                asset_id: ok_ids[2].0.clone(),
                version_id: None,
            }],
        },
        Some("export-frames-doc"),
    ));
    assert_eq!(frames_error.code, ErrorCode::UnsupportedType);
    ws.stop();

    // Tool-missing workspace: PDF and ZIP remain readable/exportable and report tool_missing.
    let mut missing = Workspace::start_env(&[("PATH", "/nonexistent-shiori-tools")]);
    missing.write("doc.pdf", &build_pdf());
    missing.write(
        "archive.zip",
        &build_zip(&[ZipEntrySpec::file("note.txt", b"tool missing keyword")]),
    );
    let plan = missing.plan(vec![item("doc.pdf"), item("archive.zip")]);
    assert_eq!(plan.success_count, 2, "tool-missing plan: {plan:?}");
    let job = missing.commit_plan(&plan);
    assert_eq!(
        job.status,
        JobStatus::Succeeded,
        "tool-missing job: {job:?}"
    );
    let JobResult::ImportCommit(commit) = job.result.expect("result") else {
        panic!("expected import commit");
    };
    let pdf_id = commit.items[0].asset_id.clone().unwrap();
    let zip_id = commit.items[1].asset_id.clone().unwrap();
    let pdf_inspect = missing
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: pdf_id.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("tool-missing pdf inspect");
    assert_eq!(
        pdf_inspect.profile.parse_state,
        ContentParseState::ToolMissing
    );
    assert_eq!(
        pdf_inspect.profile.preview_state,
        ContentPreviewState::ToolMissing
    );
    assert!(pdf_inspect.units_summary.total == 0);
    let pdf_preview = missing
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: pdf_id.clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("tool-missing pdf preview");
    assert_eq!(pdf_preview.kind, ContentPreviewKind::DocumentText);
    assert!(pdf_preview.blocks.is_empty());
    assert!(
        pdf_preview
            .warnings
            .iter()
            .any(|w| w.code == "tool_missing")
    );
    let zip_inspect = missing
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: zip_id.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("tool-missing zip inspect");
    assert_eq!(
        zip_inspect.profile.parse_state,
        ContentParseState::ToolMissing
    );
    assert_eq!(zip_inspect.units_summary.total, 1);
    let formats = missing.admin.content_formats().expect("formats missing");
    let pdf_format = formats
        .formats
        .iter()
        .find(|format| format.format_id == "pdf")
        .unwrap();
    assert!(
        pdf_format
            .tools
            .iter()
            .any(|tool| !tool.available && tool.required)
    );
    let raw = missing
        .admin
        .content_read(&ContentReadParams {
            asset_id: pdf_id,
            version_id: None,
            file_role: None,
            ordinal: None,
            offset: None,
            max_bytes: None,
        })
        .expect("raw read pdf");
    assert_eq!(raw.mime, "application/pdf");
    let target = missing._tmp.path().join("tool-export");
    fs::create_dir_all(&target).unwrap();
    let submit = missing
        .admin
        .assets_export(
            &ExportParams {
                target_dir: target.to_string_lossy().into_owned(),
                relative_dir: Some("out".to_string()),
                spec: Some(ExportSpec {
                    mode: Some(ExportMode::SourceFiles),
                    format: None,
                    selection: None,
                    timed: None,
                }),
                items: vec![ExportItemRequest {
                    asset_id: zip_id,
                    version_id: None,
                }],
            },
            Some("tool-export"),
        )
        .expect("tool export");
    let export_job = missing.wait_job(&submit.job_id);
    assert_eq!(export_job.status, JobStatus::Succeeded, "{export_job:?}");
    assert_eq!(
        fs::read(target.join("out/items/0000/source/archive.zip")).unwrap(),
        build_zip(&[ZipEntrySpec::file("note.txt", b"tool missing keyword")])
    );
    let delivery = missing
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .expect("zip delivery");
    let manifest: Value =
        serde_json::from_str(&delivery.manifest_json.expect("zip manifest")).unwrap();
    assert_eq!(
        manifest["items"][0]["source"]["asset_class"],
        json!("bundle")
    );
    missing.stop();
}

// ---------------------------------------------------------------------------
// Schema v18 migration, backup/restore validation, content rebuild & index
// ---------------------------------------------------------------------------

fn rehash_backup_manifest(backup_dir: &Path, mutate: impl FnOnce(&mut Value)) {
    let manifest_path = backup_dir.join("backup.json");
    let bytes = fs::read(&manifest_path).expect("manifest");
    let mut value: Value = serde_json::from_slice(&bytes).expect("manifest json");
    let catalog_bytes = fs::read(backup_dir.join("catalog.db")).expect("catalog");
    let catalog_sha = shiori_core::process::auth::sha256_hex(&catalog_bytes);
    value["catalog_sha256"] = Value::String(catalog_sha);
    mutate(&mut value);
    let canonical = shiori_core::storage::canonical_json::canonical_json_bytes(&value)
        .expect("canonical manifest");
    fs::write(&manifest_path, canonical).expect("write manifest");
}

#[test]
fn schema_v18_migration_backup_restore_and_content_rebuild() {
    let mut ws = Workspace::start();
    ws.write("docs/table.csv", b"key,value\nrow,legacy\n");
    ws.write("docs/note.md", b"# Keep\n\nmigrated content keyword\n");
    ws.write("image/atlas.png", &texture_png(64, 32));
    let png_single = encode_png(16, 16, &vec![128u8; 16 * 16 * 4]);
    ws.write("image/single.png", &png_single);
    let plan = ws.plan(vec![
        item("docs/table.csv"),
        item("docs/note.md"),
        item("image/single.png"),
    ]);
    assert_eq!(plan.success_count, 3, "plan: {plan:?}");
    let job = ws.commit_plan(&plan);
    assert_eq!(job.status, JobStatus::Succeeded, "job: {job:?}");
    let JobResult::ImportCommit(commit) = job.result.expect("result") else {
        panic!("expected import commit");
    };
    let csv_id = commit.items[0].asset_id.clone().unwrap();
    let note_id = commit.items[1].asset_id.clone().unwrap();
    let png_id = commit.items[2].asset_id.clone().unwrap();
    let png_version = commit.items[2].version_id.clone().unwrap();

    // Update metadata, relation and collection membership.
    let updated = ws
        .admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: csv_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("Legacy Table".to_string()),
                        tags_add: Some(vec!["legacy-tag".to_string()]),
                        relations_add: Some(vec![RelationRef {
                            kind: RelationKind::References,
                            asset_id: note_id.clone(),
                        }]),
                        ..MetadataPatch::default()
                    },
                }],
            },
            Some("migrate-metadata"),
        )
        .expect("update metadata");
    assert_eq!(updated.success_count, 1);
    let collection_id = ws
        .admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Create {
                    name: "Legacy Collection".to_string(),
                    description: None,
                }],
            },
            Some("migrate-collection"),
        )
        .expect("create collection")
        .operations[0]
        .collection_id
        .clone()
        .unwrap();
    let added = ws
        .admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::AddMembers {
                    collection_id: collection_id.clone(),
                    asset_ids: vec![csv_id.clone()],
                }],
            },
            Some("migrate-collection-add"),
        )
        .expect("add member");
    assert_eq!(added.success_count, 1);
    // Ensure search doc / content units exist before backup.
    let before_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("legacy".to_string()),
            filters: SearchFilters::default(),
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search before migration");
    assert_eq!(before_search.items.len(), 1, "{before_search:?}");
    ws.stop();

    // Simulate a schema v17 library by removing v18 additions.
    {
        let conn = Connection::open(ws.library.join("catalog.db")).unwrap();
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS content_units;
             DROP TABLE IF EXISTS content_profiles;
             DROP TABLE IF EXISTS media_frames;
             DROP TABLE IF EXISTS timed_tracks;
             DROP TABLE IF EXISTS media_checkpoints;
             CREATE TABLE assets_downgraded AS SELECT * FROM assets;
             CREATE UNIQUE INDEX idx_assets_downgraded_pk ON assets_downgraded(asset_id);
             DROP TABLE assets;
             ALTER TABLE assets_downgraded RENAME TO assets;
             CREATE INDEX IF NOT EXISTS idx_assets_lifecycle ON assets(lifecycle, purge_after_epoch);
             CREATE INDEX IF NOT EXISTS idx_assets_current_version ON assets(current_version_id);
             DROP TABLE IF EXISTS asset_classes;
             ALTER TABLE version_file_refs DROP COLUMN relative_path;
             ALTER TABLE search_documents DROP COLUMN content_json;
             DELETE FROM settings WHERE key = 'search_documents_reconcile';
             DELETE FROM analysis_policies WHERE task_kind = 'transcription';
             DROP TABLE IF EXISTS transfer_receipts;
             DROP TABLE IF EXISTS conflict_decisions;
             DELETE FROM settings WHERE key = 'event_stream_epoch';
             DELETE FROM schema_migrations WHERE version IN (18, 19, 20, 21, 22, 23);
             INSERT INTO approvals(
                approval_id, action, requester_kind, requester_principal_id, params_json,
                payload_digest, preview_digest, status, created_at, expires_at, expires_epoch
             ) VALUES (
                '018f4c2a-0000-7000-8000-00000000ab01', 'assets.trash', 'ai',
                'legacy-agent', '{}', 'payload', 'preview', 'pending',
                '2026-12-23T11:00:00Z', '2026-12-23T13:00:00Z', 1798020000
             );",
        )
        .expect("downgrade to v17");
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    }
    let meta_path = ws.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(17);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();
    ws.restart();
    assert_eq!(
        ws.admin.server_info().expect("info").library_schema_version,
        23
    );
    let backups: Vec<String> = fs::read_dir(ws.library.join("backups"))
        .expect("backups")
        .flatten()
        .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        backups
            .iter()
            .any(|name| name.starts_with("migration-v17-to-v23-")),
        "{backups:?}"
    );
    // v17 data (assets, versions, metadata, relations, collections, approvals)
    // survived the migration and the v18 registry is populated.
    let csv = ws.get_asset(&csv_id);
    assert_eq!(csv.metadata.fields.title.as_deref(), Some("Legacy Table"));
    assert!(
        csv.metadata
            .fields
            .relations
            .iter()
            .any(|relation| relation.kind == RelationKind::References
                && relation.asset_id == note_id)
    );
    assert!(csv.metadata.fields.collections.contains(&collection_id));
    let png = ws.get_asset(&png_id);
    assert_eq!(png.version.version_id, png_version);
    assert_eq!(png.version.frame_map.mode, FrameStructureMode::Single);
    let png_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: png_id.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect png");
    assert_eq!(png_inspect.profile.format_id, "png");
    assert_eq!(
        png_inspect.capability.preview_via.as_deref(),
        Some("previews.get")
    );
    assert_eq!(png_inspect.units_summary.total, 0);
    {
        let conn = Connection::open(ws.library.join("catalog.db")).unwrap();
        let classes: i64 = conn
            .query_row("SELECT COUNT(*) FROM asset_classes", [], |row| row.get(0))
            .unwrap();
        assert!(classes >= 7);
        let mut statement = conn.prepare("PRAGMA foreign_key_check").unwrap();
        let violations = statement
            .query_map([], |_| Ok(()))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(violations.is_empty());
        let integrity: String = conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(integrity, "ok");
        let approval_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM approvals WHERE approval_id = '018f4c2a-0000-7000-8000-00000000ab01'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(approval_count, 1);
    }
    // Content derived data was dropped with v18 in the downgrade; content.inspect
    // re-derives it from the authoritative file package.
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: csv_id.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect after migration");
    assert_eq!(inspect.profile.format_id, "csv");
    assert_eq!(inspect.units_summary.total, 4);
    // Re-derive the other document's content lazily as well.
    ws.admin
        .content_inspect(&ContentInspectParams {
            asset_id: note_id.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect note after migration");
    let search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("migrated".to_string()),
            filters: SearchFilters::default(),
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search after migration");
    assert_eq!(search.items.len(), 1, "{search:?}");
    assert_eq!(search.items[0].asset_id, note_id);

    // Index pause/resume and rebuild keep content searchable.
    ws.admin
        .admin_maintenance_pause_index(Some("pause-index"))
        .expect("pause index");
    let paused_rebuild = expect_api_error(ws.admin.admin_maintenance_rebuild_index(
        &RebuildIndexParams { scope: None },
        Some("rebuild-paused"),
    ));
    assert_eq!(paused_rebuild.code, ErrorCode::Conflict);
    assert_eq!(paused_rebuild.details["reason"], json!("index_paused"));
    let paused_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("migrated".to_string()),
            filters: SearchFilters::default(),
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search while index paused");
    assert_eq!(paused_search.items.len(), 1, "{paused_search:?}");
    ws.admin
        .admin_maintenance_resume_index(Some("resume-index"))
        .expect("resume index");
    let rebuild = ws
        .admin
        .admin_maintenance_rebuild_index(&RebuildIndexParams { scope: None }, Some("rebuild-all"))
        .expect("rebuild index");
    assert!(rebuild.cleared_search_documents >= 1);
    assert!(rebuild.search_documents_reconcile);
    let rebuilt_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("migrated".to_string()),
            filters: SearchFilters::default(),
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search after rebuild");
    assert_eq!(rebuilt_search.items.len(), 1, "{rebuilt_search:?}");

    // Backup creation, verification and negative validation for v18 schema.
    let backup_parent = ws._tmp.path().join("backups-out");
    fs::create_dir_all(&backup_parent).unwrap();
    let backup_dir = backup_parent.join("good");
    let info = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            Some("backup-v18"),
        )
        .expect("create backup");
    assert_eq!(info.library_schema_version, 23);
    let verified = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: info.path.clone(),
        })
        .expect("verify backup");
    assert!(verified.valid, "{verified:?}");
    assert_eq!(verified.library_schema_version, Some(23));

    let backup_path = PathBuf::from(&info.path);
    // Missing content_units table must invalidate the backup.
    let missing_table = ws._tmp.path().join("bad-missing-table");
    copy_dir_recursive(&backup_path, &missing_table);
    {
        let conn = Connection::open(missing_table.join("catalog.db")).unwrap();
        conn.execute_batch("DROP TABLE content_units;").unwrap();
    }
    rehash_backup_manifest(&missing_table, |_| {});
    let verify_bad = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: missing_table.to_string_lossy().into_owned(),
        })
        .expect("verify bad table");
    assert!(!verify_bad.valid);
    assert!(
        verify_bad
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"),
        "{verify_bad:?}"
    );
    let restore_bad = expect_api_error(
        ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: missing_table.to_string_lossy().into_owned(),
                target_path: ws
                    ._tmp
                    .path()
                    .join("restore-bad-table")
                    .to_string_lossy()
                    .into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        ),
    );
    assert_eq!(restore_bad.code, ErrorCode::InvalidRequest);
    assert_eq!(restore_bad.details["reason"], json!("backup_invalid"));
    // Missing content column must invalidate the backup.
    let missing_column = ws._tmp.path().join("bad-missing-column");
    copy_dir_recursive(&backup_path, &missing_column);
    {
        let conn = Connection::open(missing_column.join("catalog.db")).unwrap();
        conn.execute_batch("ALTER TABLE content_profiles DROP COLUMN limitations_json;")
            .unwrap();
    }
    rehash_backup_manifest(&missing_column, |_| {});
    let verify_col = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: missing_column.to_string_lossy().into_owned(),
        })
        .expect("verify bad column");
    assert!(!verify_col.valid);
    assert!(
        verify_col
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"),
        "{verify_col:?}"
    );
    // Missing search_documents.content_json must also invalidate the backup.
    let missing_content_json = ws._tmp.path().join("bad-missing-content-json");
    copy_dir_recursive(&backup_path, &missing_content_json);
    {
        let conn = Connection::open(missing_content_json.join("catalog.db")).unwrap();
        conn.execute_batch("ALTER TABLE search_documents DROP COLUMN content_json;")
            .unwrap();
    }
    rehash_backup_manifest(&missing_content_json, |_| {});
    let verify_content_json = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: missing_content_json.to_string_lossy().into_owned(),
        })
        .expect("verify missing content_json");
    assert!(!verify_content_json.valid);
    assert!(
        verify_content_json
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"),
        "{verify_content_json:?}"
    );
    let restore_content_json = expect_api_error(
        ws.admin.admin_backup_restore(
            &BackupRestoreParams {
                backup_path: missing_content_json.to_string_lossy().into_owned(),
                target_path: ws
                    ._tmp
                    .path()
                    .join("restore-bad-content-json")
                    .to_string_lossy()
                    .into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        ),
    );
    assert_eq!(restore_content_json.code, ErrorCode::InvalidRequest);
    assert_eq!(
        restore_content_json.details["reason"],
        json!("backup_invalid")
    );
    // Orphan content unit row (foreign key violation) must be detected.
    let orphan = ws._tmp.path().join("bad-orphan");
    copy_dir_recursive(&backup_path, &orphan);
    {
        let conn = Connection::open(orphan.join("catalog.db")).unwrap();
        conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
        conn.execute(
            "UPDATE content_units SET version_id = '018f4c2a-0000-7000-8000-00000000ffff' WHERE rowid = (SELECT MIN(rowid) FROM content_units)",
            [],
        )
        .unwrap();
    }
    rehash_backup_manifest(&orphan, |_| {});
    let verify_orphan = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: orphan.to_string_lossy().into_owned(),
        })
        .expect("verify orphan");
    assert!(!verify_orphan.valid);
    assert!(
        verify_orphan
            .issues
            .iter()
            .any(|issue| issue.code == "foreign_key_violation"),
        "{verify_orphan:?}"
    );

    // Valid restore: derived content is cleared and content.inspect re-derives
    // (or retains readable capability) on the restored library.
    let restore_target = ws._tmp.path().join("restored-library");
    let restore = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: info.path.clone(),
                target_path: restore_target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(info.snapshot_sha256.clone()),
            },
            Some("restore-v18"),
        )
        .expect("restore");
    assert_eq!(restore.library_schema_version, 23);
    assert!(restore.derived_cleared);
    let restore_runtime = ws._tmp.path().join("restored-runtime");
    let restore_log = ws._tmp.path().join("restored-core.log");
    let (proc, mut restored_admin) = CoreProc::start(
        &PathBuf::from(&restore.library_path),
        &restore_runtime,
        &restore_log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_CLOCK_RFC3339", TEST_CLOCK),
        ],
    );
    let restored_png = restored_admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: png_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("restored asset")
        .items[0]
        .asset
        .clone()
        .expect("asset");
    assert_eq!(restored_png.version.version_id, png_version);
    let restored_inspect = restored_admin
        .content_inspect(&ContentInspectParams {
            asset_id: csv_id.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("restored content inspect");
    assert_eq!(restored_inspect.profile.format_id, "csv");
    assert_eq!(restored_inspect.units_summary.total, 4);
    // Content tables were cleared by restore and re-derived from the
    // authoritative packages: the requested CSV inspect and the background
    // search reconciler repair all missing active profiles (CSV + note).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let conn = Connection::open(Path::new(&restore.library_path).join("catalog.db")).unwrap();
        let profile_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM content_profiles", [], |row| {
                row.get(0)
            })
            .unwrap();
        let distinct_versions: i64 = conn
            .query_row(
                "SELECT COUNT(DISTINCT version_id) FROM content_profiles",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let per_version_max: i64 = conn
            .query_row(
                "SELECT COALESCE(MAX(c), 0) FROM (SELECT COUNT(*) AS c FROM content_profiles GROUP BY version_id)",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(per_version_max, 1, "profiles must be unique per version");
        if profile_count == 2 && distinct_versions == 2 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "restored content profiles not repaired: {profile_count}/{distinct_versions}"
        );
        drop(conn);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    proc.stop();
    ws.stop();
}

#[test]
fn detect_and_previews_capability_for_non_frame_and_atlas() {
    let mut ws = Workspace::start();
    write_atlas_fixtures(&ws);
    ws.write("docs/info.md", b"# heading\n\nplain document text\n");
    let root_id = ws.add_root();
    let atlas_detect = ws
        .admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id.clone()),
            upload_id: None,
            source: "atlas/aseprite.json".to_string(),
        })
        .expect("detect atlas");
    assert_eq!(atlas_detect.candidates.len(), 1, "{atlas_detect:?}");
    assert_eq!(
        atlas_detect.candidates[0].source_kind,
        FrameStructureCandidateSource::AtlasDescription
    );
    assert_eq!(
        atlas_detect.candidates[0].frame_structure.mode,
        FrameStructureMode::Explicit
    );
    let doc_detect = expect_api_error(ws.admin.assets_frame_structure_detect(
        &DetectFrameStructureParams {
            root_id: Some(root_id.clone()),
            upload_id: None,
            source: "docs/info.md".to_string(),
        },
    ));
    assert_eq!(doc_detect.code, ErrorCode::UnsupportedType);
    assert_eq!(
        doc_detect.details["reason"],
        json!("unsupported_asset_class")
    );
    assert!(doc_detect.details.contains_key("capability"));
    // Import the document and check previews.get capability error + content.preview.
    let plan = ws.plan(vec![item("docs/info.md")]);
    assert_eq!(plan.success_count, 1);
    let job = ws.commit_plan(&plan);
    let JobResult::ImportCommit(commit) = job.result.expect("result") else {
        panic!("expected import commit");
    };
    let asset_id = commit.items[0].asset_id.clone().unwrap();
    let preview_error = expect_api_error(ws.admin.previews_get(&PreviewsGetParams {
        asset_id: asset_id.clone(),
        version_id: None,
        kind: PreviewKind::Frame,
        sequence: None,
        frame_key: None,
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(preview_error.code, ErrorCode::UnsupportedType);
    assert_eq!(
        preview_error.details["reason"],
        json!("unsupported_asset_class")
    );
    assert_eq!(
        preview_error.details["preview_method"],
        json!("content.preview")
    );
    assert!(preview_error.details.contains_key("capability"));
    let content_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id,
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("content preview document");
    assert_eq!(content_preview.kind, ContentPreviewKind::DocumentText);
    assert!(!content_preview.blocks.is_empty());
    ws.stop();
}

#[test]
fn content_preview_title_access_table_budget_subtitles_and_unicode_search() {
    let mut ws = Workspace::start();
    ws.write("docs/secret.txt", b"alpha document body\n");
    ws.write("docs/table.csv", b"ab,cdef\ngh,i\n");
    ws.write(
        "docs/subs.srt",
        b"1\n00:00:01,000 --> 00:00:02,000\nalpha first cue\n\n2\n00:00:05,000 --> 00:00:06,500\nalpha second cue\n",
    );
    ws.write("blob/opaque.bin", &[0u8, 159, 146, 150, 0, 255, 1, 2, 3, 4]);
    let mut unicode_text = "K".repeat(120);
    unicode_text.push_str(&"İ".repeat(60));
    unicode_text.push_str("多字节中文关键词目标");
    unicode_text.push_str(&"尾".repeat(200));
    ws.write("docs/unicode.txt", unicode_text.as_bytes());

    let plan = ws.plan(vec![
        item_with_title("docs/secret.txt", "Secret Title"),
        item_with_title("docs/table.csv", "Table Title"),
        item_with_title("docs/subs.srt", "Subs Title"),
        item_with_title("blob/opaque.bin", "Opaque Title"),
        item("docs/unicode.txt"),
    ]);
    assert_eq!(plan.success_count, 5, "plan: {plan:?}");
    let job = ws.commit_plan(&plan);
    assert_eq!(job.status, JobStatus::Succeeded, "job: {job:?}");
    let JobResult::ImportCommit(commit) = job.result.expect("result") else {
        panic!("expected import commit");
    };
    let ids: Vec<String> = commit
        .items
        .iter()
        .map(|item| item.asset_id.clone().expect("asset id"))
        .collect();

    let admin_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: ids[0].clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("admin preview");
    assert_eq!(admin_preview.title.as_deref(), Some("Secret Title"));
    assert_eq!(admin_preview.kind, ContentPreviewKind::DocumentText);

    // Table preview honors max_chars and keeps legal row/cell structure.
    let table_budget = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: ids[1].clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: Some(5),
            limit: None,
            ..Default::default()
        })
        .expect("table budget preview");
    assert_eq!(table_budget.kind, ContentPreviewKind::Table);
    assert!(table_budget.truncated);
    assert!(table_budget.sheets[0].truncated);
    assert_eq!(
        table_budget.sheets[0].rows,
        vec![
            vec!["ab".to_string(), "cde".to_string()],
            vec![String::new(), String::new()]
        ]
    );
    let chars_used: usize = table_budget.sheets[0]
        .rows
        .iter()
        .flat_map(|row| row.iter())
        .map(|cell| cell.chars().count())
        .sum();
    assert_eq!(chars_used, 5);
    let table_full = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: ids[1].clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("table full preview");
    assert!(!table_full.truncated);
    assert_eq!(
        table_full.sheets[0].rows,
        vec![
            vec!["ab".to_string(), "cdef".to_string()],
            vec!["gh".to_string(), "i".to_string()]
        ]
    );

    let subs_time = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: ids[2].clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: Some(1500),
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("subs time preview");
    assert_eq!(subs_time.cues.len(), 1);
    assert!(!subs_time.truncated);
    let subs_limit = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: ids[2].clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: Some(1),
            ..Default::default()
        })
        .expect("subs limit preview");
    assert_eq!(subs_limit.cues.len(), 1);
    assert!(subs_limit.truncated);

    // Unicode case folding must not misalign snippet slicing.
    let unicode_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("关键词目标".to_string()),
            filters: SearchFilters {
                format_id: Some("plain_text".to_string()),
                ..SearchFilters::default()
            },
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("unicode search");
    let unicode_item = unicode_search
        .items
        .iter()
        .find(|item| item.asset_id == ids[4])
        .expect("unicode item");
    let locations = unicode_item
        .content_locations
        .as_ref()
        .expect("unicode locations");
    assert!(
        locations
            .iter()
            .any(|location| location.snippet.contains("关键词目标")),
        "{locations:?}"
    );

    // Field-level deny hides title in every preview branch, including unsupported.
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "preview-agent".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::All,
                asset_ids: None,
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            Some("preview-allow"),
        )
        .expect("allow rule");
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "preview-agent".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::All,
                asset_ids: None,
                placement_prefix: None,
                field_scope: AccessFieldScope::Names,
                fields: Some(vec!["title".to_string()]),
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            Some("preview-deny-title"),
        )
        .expect("deny rule");
    let opened = ApiClient::open_session(
        &ws.runtime,
        &OpenSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "preview-agent".to_string(),
                display_name: None,
            },
            adapter: "test".to_string(),
            client_name: None,
        },
    )
    .expect("open ai session");
    let mut ai = ApiClient::connect_data(&ws.runtime, opened.token).expect("connect ai");
    let ai_doc = ai
        .content_preview(&ContentPreviewParams {
            asset_id: ids[0].clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("ai document preview");
    assert_eq!(ai_doc.title, None);
    assert_eq!(ai_doc.kind, ContentPreviewKind::DocumentText);
    assert!(!ai_doc.blocks.is_empty());
    let ai_table = ai
        .content_preview(&ContentPreviewParams {
            asset_id: ids[1].clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("ai table preview");
    assert_eq!(ai_table.title, None);
    assert!(!ai_table.sheets[0].rows.is_empty());
    let ai_opaque = ai
        .content_preview(&ContentPreviewParams {
            asset_id: ids[3].clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("ai opaque preview");
    assert_eq!(ai_opaque.kind, ContentPreviewKind::Unsupported);
    assert_eq!(ai_opaque.title, None);
    ws.stop();
}

#[test]
fn replace_content_stages_single_source_snapshot() {
    let mut ws = Workspace::start_env(&[("SHIORI_TEST_CONTENT_SOURCE_DELAY_MS", "250")]);
    ws.write("docs/initial.txt", b"initial\n");
    let plan = ws.plan(vec![item("docs/initial.txt")]);
    assert_eq!(plan.success_count, 1, "plan: {plan:?}");
    let job = ws.commit_plan(&plan);
    let JobResult::ImportCommit(commit) = job.result.expect("result") else {
        panic!("expected import commit");
    };
    let asset_id = commit.items[0].asset_id.clone().unwrap();
    let initial_version = commit.items[0].version_id.clone().unwrap();
    let root_id = ws.add_root();
    let old_bytes = b"alpha old snapshot\n";
    ws.write("docs/replacement.txt", old_bytes);
    let source_path = ws.root.join("docs/replacement.txt");
    let writer_path = source_path.clone();
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(80));
        fs::write(&writer_path, b"beta new snapshot\n").expect("mutate source");
    });
    let replaced = ws
        .admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset_id.clone(),
                expected_version: initial_version,
                root_id: Some(root_id),
                upload_id: None,
                source: "docs/replacement.txt".to_string(),
                files: None,
                frame_structure: None,
                reuse_frame_structure: None,
                dry_run: None,
            },
            Some("replace-snapshot"),
        )
        .expect("replace content");
    writer.join().expect("writer thread");
    assert!(replaced.applied);
    assert_eq!(
        fs::read(&source_path).expect("source after race"),
        b"beta new snapshot\n"
    );
    let expected_sha = shiori_core::process::auth::sha256_hex(old_bytes);
    let asset = ws.get_asset(&asset_id);
    let file_ref = &asset.version.file_refs[0];
    assert_eq!(file_ref.blob_sha256, expected_sha);
    assert_eq!(file_ref.size_bytes, old_bytes.len() as u64);
    assert_eq!(asset.version.technical_facts.sha256, expected_sha);
    let blob_path = ws
        .library
        .join("blobs")
        .join(&expected_sha[0..2])
        .join(&expected_sha[2..4])
        .join(&expected_sha);
    assert_eq!(fs::read(&blob_path).expect("blob bytes"), old_bytes);
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id,
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect replaced");
    assert_eq!(inspect.profile.format_id, "plain_text");
    let unit_texts: Vec<&str> = inspect
        .units
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter_map(|unit| unit.text_preview.as_deref())
        .collect();
    assert_eq!(unit_texts, vec!["alpha old snapshot"]);
    ws.stop();
}

#[test]
fn zip_rejects_unsafe_entries_and_cleans_staged_archive() {
    let mut ws = Workspace::start();
    ws.write(
        "bundle/glob.zip",
        &build_zip(&[ZipEntrySpec::file("*.txt", b"x")]),
    );
    ws.write(
        "bundle/query.zip",
        &build_zip(&[ZipEntrySpec::file("a?b.txt", b"x")]),
    );
    ws.write(
        "bundle/bracket.zip",
        &build_zip(&[ZipEntrySpec::file("a[0].txt", b"x")]),
    );
    ws.write(
        "bundle/dash.zip",
        &build_zip(&[ZipEntrySpec::file("-rf.txt", b"x")]),
    );
    let control_name = "bad\u{7}.txt";
    ws.write(
        "bundle/control.zip",
        &build_zip(&[ZipEntrySpec::file(control_name, b"x")]),
    );
    ws.write(
        "bundle/absolute.zip",
        &build_zip(&[ZipEntrySpec::file("/abs.txt", b"x")]),
    );
    let plan = ws.plan(vec![
        item("bundle/glob.zip"),
        item("bundle/query.zip"),
        item("bundle/bracket.zip"),
        item("bundle/dash.zip"),
        item("bundle/control.zip"),
        item("bundle/absolute.zip"),
    ]);
    assert_eq!(plan.success_count, 0, "plan: {plan:?}");
    assert_eq!(plan.failure_count, 6);
    for (index, item) in plan.items.iter().enumerate().take(5) {
        let error = item.error.as_ref().expect("error");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(
            error.details["reason"],
            json!("zip_unsafe_entry"),
            "index {index}: {item:?}"
        );
    }
    let absolute_error = plan.items[5].error.as_ref().expect("error");
    assert_eq!(
        absolute_error.details["reason"],
        json!("zip_path_traversal")
    );
    if which("unzip") {
        let mut bad_size = ZipEntrySpec::file("bad.txt", b"short");
        bad_size.uncompressed_size = Some(500);
        ws.write("bundle/bad-size.zip", &build_zip(&[bad_size]));
        let bad_plan = ws.plan(vec![item("bundle/bad-size.zip")]);
        assert_eq!(bad_plan.failure_count, 1, "plan: {bad_plan:?}");
        let error = bad_plan.items[0].error.as_ref().expect("error");
        assert_eq!(error.details["reason"], json!("invalid_zip"));
        let temp_dir = ws.library.join("tmp").join("content");
        if let Ok(entries) = fs::read_dir(&temp_dir) {
            let leftovers: Vec<String> = entries
                .filter_map(Result::ok)
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter(|name| name.ends_with(".zip"))
                .collect();
            assert!(
                leftovers.is_empty(),
                "staged ZIP left behind: {leftovers:?}"
            );
        }
    }
    ws.stop();
}

#[test]
fn content_budgets_reject_incrementally() {
    let mut ws = Workspace::start();
    let columns = vec!["a"; MAX_TABLE_COLUMNS + 1].join(",");
    ws.write("limits/columns.csv", format!("{columns}\n").as_bytes());
    let mut cells = String::new();
    for _ in 0..1000 {
        cells.push_str(&",".repeat(100));
        cells.push('\n');
    }
    ws.write("limits/cells.csv", cells.as_bytes());
    let mut cues = String::new();
    for index in 1..=(MAX_CONTENT_UNITS + 1) {
        cues.push_str(&format!("{index}\n00:00:01,000 --> 00:00:02,000\nx\n\n"));
    }
    ws.write("limits/cues.srt", cues.as_bytes());
    let plan = ws.plan(vec![
        item("limits/columns.csv"),
        item("limits/cells.csv"),
        item("limits/cues.srt"),
    ]);
    assert_eq!(plan.success_count, 0, "plan: {plan:?}");
    assert_eq!(plan.failure_count, 3);
    let expectations = [
        ("table_columns", 0),
        ("table_cells", 1),
        ("content_units", 2),
    ];
    for (limit, index) in expectations {
        let error = plan.items[index].error.as_ref().expect("error");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.details["reason"], json!("content_limit_exceeded"));
        assert_eq!(error.details["limit"], json!(limit));
    }
    ws.stop();
}

#[test]
fn atlas_rotation_degrees_and_libgdx_index_sequences() {
    let mut ws = Workspace::start();
    ws.write("atlas/page.png", &texture_png(32, 16));
    ws.write(
        "atlas/spine_degrees.atlas",
        b"page.png\nsize: 32, 16\nreg_a\n  bounds: 0, 0, 16, 8\n  rotate: 90\nreg_b\n  bounds: 16, 0, 16, 8\n  degrees: 90\n",
    );
    ws.write(
        "atlas/spine_bad_degrees.atlas",
        b"page.png\nsize: 32, 16\nreg180\n  bounds: 0, 0, 16, 8\n  degrees: 180\n",
    );
    ws.write(
        "atlas/libgdx_index.atlas",
        b"page.png\nsize: 32, 16\nwalk\n  rotate: false\n  xy: 0, 0\n  size: 16, 16\n  orig: 16, 16\n  offset: 0, 0\n  index: 1\nwalk\n  rotate: false\n  xy: 16, 0\n  size: 16, 16\n  orig: 16, 16\n  offset: 0, 0\n  index: 0\npanel\n  rotate: false\n  xy: 0, 0\n  size: 8, 8\n  orig: 8, 8\n  offset: 0, 0\n  index: -1\n  split: 2, 2, 2, 2\n  pad: 1, 1, 1, 1\n",
    );
    let plan = ws.plan(vec![
        item_with_files(
            "atlas/spine_degrees.atlas",
            vec![("texture", "atlas/page.png", "page.png")],
        ),
        item_with_files(
            "atlas/spine_bad_degrees.atlas",
            vec![("texture", "atlas/page.png", "page.png")],
        ),
        item_with_files(
            "atlas/libgdx_index.atlas",
            vec![("texture", "atlas/page.png", "page.png")],
        ),
    ]);
    assert_eq!(plan.success_count, 2, "plan: {plan:?}");
    assert_eq!(plan.failure_count, 1);
    let bad = plan.items[1].error.as_ref().expect("error");
    assert_eq!(bad.code, ErrorCode::InvalidRequest);
    assert_eq!(bad.details["reason"], json!("unsupported_atlas_rotation"));
    let job = ws.commit_plan(&plan);
    assert_eq!(job.status, JobStatus::Partial, "job: {job:?}");
    let JobResult::ImportCommit(commit) = job.result.expect("result") else {
        panic!("expected import commit");
    };
    let spine_id = commit.items[0].asset_id.clone().unwrap();
    let libgdx_id = commit.items[2].asset_id.clone().unwrap();

    let spine_asset = ws.get_asset(&spine_id);
    assert_eq!(spine_asset.version.frame_map.frames.len(), 2);
    for (index, frame) in spine_asset.version.frame_map.frames.iter().enumerate() {
        assert_eq!(frame.rotated, Some(true), "frame {index}");
        assert_eq!(
            frame.rect,
            Rect {
                x: (index as u32) * 16,
                y: 0,
                width: 16,
                height: 8
            }
        );
    }

    let libgdx_asset = ws.get_asset(&libgdx_id);
    assert_eq!(libgdx_asset.version.frame_map.frames.len(), 3);
    let frame_keys: Vec<&str> = libgdx_asset
        .version
        .frame_map
        .frames
        .iter()
        .map(|frame| frame.key.as_str())
        .collect();
    assert_eq!(frame_keys, vec!["walk", "walk#2", "panel"]);
    let walk_sequence = libgdx_asset
        .version
        .sequences
        .iter()
        .find(|sequence| sequence.name == "walk")
        .expect("walk sequence");
    assert_eq!(walk_sequence.frames, vec!["walk#2", "walk"]);
    assert_eq!(walk_sequence.fps, Some(12.0));
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: libgdx_id,
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect libgdx");
    assert_eq!(inspect.profile.format_id, "libgdx_atlas");
    assert_eq!(inspect.profile.parse_state, ContentParseState::Partial);
    assert!(
        inspect
            .profile
            .warnings
            .iter()
            .any(|warning| warning.code == "atlas_nine_patch_not_represented"),
        "{:?}",
        inspect.profile.warnings
    );
    let regions = inspect.profile.statistics["regions"]
        .as_array()
        .expect("regions statistics");
    let panel = regions
        .iter()
        .find(|region| region["region"] == json!("panel"))
        .expect("panel region");
    assert_eq!(panel["index"], json!(-1));
    assert!(panel["split"].is_string());
    assert!(panel["pad"].is_string());

    let formats = ws.admin.content_formats().expect("formats");
    let libgdx_format = formats
        .formats
        .iter()
        .find(|format| format.format_id == "libgdx_atlas")
        .expect("libgdx format");
    assert_eq!(
        libgdx_format.supported_versions,
        vec!["classic".to_string()]
    );
    assert!(
        libgdx_format
            .limitations
            .iter()
            .any(|limitation| limitation.contains("nine-patch"))
    );
    let spine_format = formats
        .formats
        .iter()
        .find(|format| format.format_id == "spine_atlas")
        .expect("spine format");
    assert!(
        spine_format
            .limitations
            .iter()
            .any(|limitation| limitation.contains("0 and 90"))
    );
    ws.stop();
}

#[test]
fn ragged_csv_preview_only_materializes_the_visible_rows() {
    let mut ws = Workspace::start();
    let mut csv = String::new();
    csv.push('a');
    for _ in 1..MAX_TABLE_COLUMNS {
        csv.push(',');
    }
    csv.push('\n');
    for _ in 0..40_000 {
        csv.push_str(",\n");
    }
    ws.write("limits/ragged.csv", csv.as_bytes());
    let plan = ws.plan(vec![item("limits/ragged.csv")]);
    assert_eq!(plan.success_count, 1, "plan: {plan:?}");
    let job = ws.commit_plan(&plan);
    assert_eq!(job.status, JobStatus::Succeeded, "job: {job:?}");
    let JobResult::ImportCommit(commit) = job.result.expect("result") else {
        panic!("expected import commit");
    };
    let asset_id = commit.items[0].asset_id.clone().unwrap();
    let preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id,
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: Some(64),
            limit: Some(2),
            kind: None,
            selector: None,
        })
        .expect("ragged preview");
    assert_eq!(preview.kind, ContentPreviewKind::Table);
    assert!(preview.truncated);
    let sheet = preview.sheets.first().expect("table sheet");
    assert_eq!(sheet.rows.len(), 2);
    assert_eq!(sheet.columns as usize, MAX_TABLE_COLUMNS);
    assert_eq!(sheet.rows[0][0], "a");
    ws.stop();
}
