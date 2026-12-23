//! Shared helpers and synthetic model fixtures for phase 5.3 integration tests.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{Value, json};
use shiori_api::*;
use tempfile::TempDir;

pub const TEST_CLOCK: &str = "2026-12-24T12:00:00Z";

pub fn core_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_shiori-core"))
}

pub struct CoreProc {
    child: Child,
    pub runtime: PathBuf,
    pub log: PathBuf,
    finished: bool,
}

impl CoreProc {
    pub fn start(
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

    pub fn stop(mut self) {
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

pub struct Workspace {
    pub _tmp: TempDir,
    pub library: PathBuf,
    pub runtime: PathBuf,
    pub log: PathBuf,
    pub root: PathBuf,
    pub envs: Vec<(String, String)>,
    pub proc: Option<CoreProc>,
    pub admin: ApiClient,
}

impl Workspace {
    pub fn start() -> Self {
        Self::start_env(&[])
    }

    pub fn start_env(extra_envs: &[(&str, &str)]) -> Self {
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

    pub fn stop(&mut self) {
        if let Some(proc) = self.proc.take() {
            proc.stop();
        }
    }

    pub fn restart(&mut self) {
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

    pub fn write(&self, relative: &str, bytes: &[u8]) {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, bytes).expect("write root file");
    }

    pub fn add_root(&mut self) -> String {
        let existing = self.admin.admin_import_root_list().expect("list roots");
        if let Some(root) = existing
            .roots
            .iter()
            .find(|root| root.path == self.root.to_string_lossy())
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

    pub fn plan(&mut self, items: Vec<ImportManifestItem>) -> ImportPlanResult {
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

    pub fn wait_job(&mut self, job_id: &str) -> JobView {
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

    pub fn commit_plan(&mut self, plan: &ImportPlanResult) -> JobView {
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

    pub fn get_asset(&mut self, asset_id: &str) -> AssetView {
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

pub fn item(source: &str) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files: None,
        metadata: None,
        placement: None,
        frame_structure: None,
    }
}

pub fn item_with_files(source: &str, files: Vec<(&str, &str, &str)>) -> ImportManifestItem {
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

pub fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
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

pub fn texture_png(width: u32, height: u32) -> Vec<u8> {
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
pub fn copy_dir_recursive(src: &Path, dst: &Path) {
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

pub fn expect_api_error<T: std::fmt::Debug>(result: Result<T, ClientError>) -> ApiError {
    match result {
        Ok(value) => panic!("expected API error, got {value:?}"),
        Err(ClientError::Api(error)) => error,
        Err(other) => panic!("expected API error, got {other:?}"),
    }
}

pub fn import_items(ws: &mut Workspace, items: Vec<ImportManifestItem>) -> Vec<(String, String)> {
    let plan = ws.plan(items);
    assert_eq!(plan.failure_count, 0, "plan failures: {plan:?}");
    let job = ws.commit_plan(&plan);
    assert_eq!(job.status, JobStatus::Succeeded, "commit job: {job:?}");
    let JobResult::ImportCommit(commit) = job.result.expect("commit result") else {
        panic!("expected import_commit result");
    };
    commit
        .items
        .iter()
        .map(|item| {
            (
                item.asset_id.clone().expect("asset id"),
                item.version_id.clone().expect("version id"),
            )
        })
        .collect()
}

pub fn import_one(ws: &mut Workspace, item: ImportManifestItem) -> (String, String) {
    import_items(ws, vec![item])
        .into_iter()
        .next()
        .expect("one id")
}

pub fn rehash_backup_manifest(backup_dir: &Path, mutate: impl FnOnce(&mut Value)) {
    let manifest_path = backup_dir.join("backup.json");
    let bytes = fs::read(&manifest_path).expect("manifest");
    let mut value: Value = serde_json::from_slice(&bytes).expect("manifest json");
    let catalog_bytes = fs::read(backup_dir.join("catalog.db")).expect("catalog");
    let catalog_sha = shiori_core::auth::sha256_hex(&catalog_bytes);
    value["catalog_sha256"] = Value::String(catalog_sha);
    mutate(&mut value);
    let canonical =
        shiori_core::canonical_json::canonical_json_bytes(&value).expect("canonical manifest");
    fs::write(&manifest_path, canonical).expect("write manifest");
}

fn hex_to_bytes(text: &str) -> Vec<u8> {
    let chars: Vec<char> = text.chars().collect();
    let (pairs, _) = chars.as_chunks::<2>();
    let mut out = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let hi = pair[0].to_digit(16).expect("hex") as u8;
        let lo = pair[1].to_digit(16).expect("hex") as u8;
        out.push((hi << 4) | lo);
    }
    out
}

/// Synthetic fake moc3 header: magic/version/flags/reserved/declared size/body
/// SHA-256 + body.
pub fn moc3_bytes(version: u8, body: &[u8]) -> Vec<u8> {
    let declared = 44 + body.len();
    let digest = shiori_core::auth::sha256_hex(body);
    let mut out = Vec::with_capacity(declared);
    out.extend_from_slice(b"MOC3");
    out.push(version);
    out.push(0);
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(declared as u32).to_le_bytes());
    out.extend_from_slice(&hex_to_bytes(&digest));
    out.extend_from_slice(body);
    out
}

fn base64_data_uri(bytes: &[u8]) -> String {
    format!(
        "data:application/octet-stream;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

/// glTF 2.0 JSON with two nodes, a quad mesh, material, external PNG texture,
/// and optional skin + animation accessors.
pub fn gltf_json_fixture(
    texture_path: &str,
    include_skin_animation: bool,
    extra_extension: bool,
) -> String {
    let mut positions = Vec::new();
    for point in [
        [-1.0f32, -1.0, 0.0],
        [1.0, -1.0, 0.0],
        [1.0, 1.0, 0.0],
        [-1.0, 1.0, 0.0],
    ] {
        for value in point {
            positions.extend_from_slice(&value.to_le_bytes());
        }
    }
    let mut indices = Vec::new();
    for index in [0u16, 1, 2, 0, 2, 3] {
        indices.extend_from_slice(&index.to_le_bytes());
    }
    let mut buffer = Vec::new();
    buffer.extend_from_slice(&positions);
    let indices_offset = buffer.len();
    buffer.extend_from_slice(&indices);
    let mut buffer_views = vec![
        json!({"buffer": 0, "byteOffset": 0, "byteLength": positions.len()}),
        json!({"buffer": 0, "byteOffset": indices_offset, "byteLength": indices.len()}),
    ];
    let mut accessors = vec![
        json!({"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3"}),
        json!({"bufferView": 1, "componentType": 5123, "count": 6, "type": "SCALAR"}),
    ];
    let mut skins = Vec::new();
    let mut animations = Vec::new();
    if include_skin_animation {
        let ibm = [
            1.0f32, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        let mut ibm_bytes = Vec::new();
        for value in ibm {
            ibm_bytes.extend_from_slice(&value.to_le_bytes());
        }
        let ibm_offset = buffer.len();
        buffer.extend_from_slice(&ibm_bytes);
        buffer_views
            .push(json!({"buffer": 0, "byteOffset": ibm_offset, "byteLength": ibm_bytes.len()}));
        accessors.push(json!({"bufferView": 2, "componentType": 5126, "count": 1, "type": "MAT4"}));
        let times = [0.0f32, 1.0];
        let mut time_bytes = Vec::new();
        for value in times {
            time_bytes.extend_from_slice(&value.to_le_bytes());
        }
        let time_offset = buffer.len();
        buffer.extend_from_slice(&time_bytes);
        buffer_views
            .push(json!({"buffer": 0, "byteOffset": time_offset, "byteLength": time_bytes.len()}));
        accessors
            .push(json!({"bufferView": 3, "componentType": 5126, "count": 2, "type": "SCALAR"}));
        let translations: [f32; 6] = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        let mut trans_bytes = Vec::new();
        for value in translations {
            trans_bytes.extend_from_slice(&value.to_le_bytes());
        }
        let trans_offset = buffer.len();
        buffer.extend_from_slice(&trans_bytes);
        buffer_views.push(
            json!({"buffer": 0, "byteOffset": trans_offset, "byteLength": trans_bytes.len()}),
        );
        accessors.push(json!({"bufferView": 4, "componentType": 5126, "count": 2, "type": "VEC3"}));
        skins.push(json!({"name": "hero_rig", "joints": [0], "inverseBindMatrices": 2}));
        animations.push(json!({
            "name": "idle",
            "channels": [{"sampler": 0, "target": {"node": 0, "path": "translation"}}],
            "samplers": [{"input": 3, "output": 4, "interpolation": "LINEAR"}]
        }));
    }
    let mut root = json!({
        "asset": {"version": "2.0", "generator": "shiori-test"},
        "scene": 0,
        "scenes": [{"name": "hero_scene", "nodes": [0, 1]}],
        "nodes": [
            {"name": "hero", "mesh": 0},
            {"name": "hero_copy", "mesh": 0, "translation": [2.0, 0.0, 0.0]}
        ],
        "meshes": [{
            "name": "hero_quad",
            "primitives": [{
                "attributes": {"POSITION": 0},
                "indices": 1,
                "material": 0,
                "mode": 4
            }]
        }],
        "materials": [{
            "name": "hero_mat",
            "pbrMetallicRoughness": {
                "baseColorFactor": [0.9, 0.5, 0.2, 1.0],
                "baseColorTexture": {"index": 0}
            }
        }],
        "textures": [{"name": "hero_texture", "source": 0}],
        "images": [{"name": "hero_tex", "uri": texture_path}],
        "buffers": [{"uri": base64_data_uri(&buffer), "byteLength": buffer.len()}],
        "bufferViews": buffer_views,
        "accessors": accessors,
    });
    if !skins.is_empty() {
        root["skins"] = Value::Array(skins);
        root["nodes"][0]["skin"] = json!(0);
    }
    if !animations.is_empty() {
        root["animations"] = Value::Array(animations);
    }
    if extra_extension {
        root["extensionsUsed"] = json!(["KHR_draco_mesh_compression"]);
    }
    serde_json::to_string_pretty(&root).unwrap()
}

/// Hand-built GLB with BIN chunk geometry and an embedded PNG image.
pub fn glb_fixture() -> Vec<u8> {
    let mut bin = Vec::new();
    for point in [
        [-1.0f32, -1.0, 0.0],
        [1.0, -1.0, 0.0],
        [1.0, 1.0, 0.0],
        [-1.0, 1.0, 0.0],
    ] {
        for value in point {
            bin.extend_from_slice(&value.to_le_bytes());
        }
    }
    let indices_offset = bin.len();
    for index in [0u16, 1, 2, 0, 2, 3] {
        bin.extend_from_slice(&index.to_le_bytes());
    }
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let image_offset = bin.len();
    let image = texture_png(8, 8);
    bin.extend_from_slice(&image);
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }
    let root = json!({
        "asset": {"version": "2.0", "generator": "shiori-test-glb"},
        "scenes": [{"nodes": [0, 1]}],
        "nodes": [
            {"name": "glb_a", "mesh": 0},
            {"name": "glb_b", "mesh": 0, "translation": [1.5, 0.0, 0.0]}
        ],
        "meshes": [{
            "name": "glb_quad",
            "primitives": [{"attributes": {"POSITION": 0}, "indices": 1, "material": 0}]
        }],
        "materials": [{
            "name": "glb_mat",
            "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}
        }],
        "textures": [{"source": 0}],
        "images": [{"bufferView": 2, "mimeType": "image/png", "name": "glb_embedded"}],
        "buffers": [{"byteLength": bin.len()}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": 48},
            {"buffer": 0, "byteOffset": indices_offset, "byteLength": 12},
            {"buffer": 0, "byteOffset": image_offset, "byteLength": image.len()}
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3"},
            {"bufferView": 1, "componentType": 5123, "count": 6, "type": "SCALAR"}
        ]
    });
    let mut json_bytes = serde_json::to_vec(&root).unwrap();
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }
    let total = 12 + 8 + json_bytes.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&json_bytes);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(&bin);
    out
}

pub const OBJ_FIXTURE: &str = "mtllib crate.mtl
o crate
v -1 -1 0
v 1 -1 0
v 1 1 0
v -1 1 0
vt 0 0
vt 1 0
vt 1 1
vt 0 1
usemtl wood
f 1/1 2/2 3/3 4/4
";

pub const MTL_FIXTURE: &str = "newmtl wood
Kd 0.6 0.4 0.2
map_Kd crate_tex.png
";

pub fn spine_fixture_json() -> String {
    serde_json::to_string_pretty(&json!({
        "skeleton": {"hash": "spinehash123", "spine": "4.2.00"},
        "bones": [
            {"name": "root"},
            {"name": "hip", "parent": "root", "x": 0, "y": 0}
        ],
        "slots": [
            {"name": "body", "bone": "hip", "attachment": "body"},
            {"name": "cape", "bone": "hip", "attachment": "cape"}
        ],
        "skins": [
            {
                "name": "default",
                "attachments": {
                    "body": {"body": {"type": "region", "path": "body", "x": 0, "y": 0}},
                    "cape": {"cape": {"type": "region", "path": "cape"}}
                }
            },
            {
                "name": "alt",
                "attachments": {
                    "body": {"body": {"type": "region", "path": "body_alt"}}
                }
            }
        ],
        "animations": {
            "idle": {"bones": {"hip": {"rotate": [{"time": 0, "angle": 0}]}}},
            "walk": {
                "bones": {"hip": {"translate": [{"time": 0, "x": 0, "y": 0}]}},
                "slots": {"body": {"attachment": [{"time": 0, "name": "body"}]}}
            }
        }
    }))
    .unwrap()
}

pub const SPINE_ATLAS_FIXTURE: &str = "page1.png
size: 64, 32
format: RGBA8888
filter: Nearest, Nearest
repeat: none
body
  rotate: false
  xy: 0, 0
  size: 32, 32
  orig: 32, 32
  offset: 0, 0
cape
  rotate: false
  xy: 32, 0
  size: 32, 32
  orig: 32, 32
  offset: 0, 0

page2.png
size: 64, 32
format: RGBA8888
filter: Nearest, Nearest
repeat: none
cape
  rotate: false
  xy: 0, 0
  size: 16, 16
  orig: 16, 16
  offset: 0, 0
body_alt
  rotate: false
  xy: 16, 0
  size: 32, 32
  orig: 32, 32
  offset: 0, 0
";

pub fn live2d_fixture_json() -> String {
    serde_json::to_string_pretty(&json!({
        "Version": 4,
        "Name": "CubismSample",
        "FileReferences": {
            "Moc": "model.moc3",
            "Textures": ["textures/tex0.png", "textures/tex1.png"],
            "Expressions": [
                {"Name": "happy", "File": "expressions/happy.exp3.json"},
                {"Name": "sad", "File": "expressions/sad.exp3.json"}
            ],
            "Motions": {
                "Idle": [{"File": "motions/idle.motion3.json", "Name": "idle"}],
                "Tap": [{"File": "motions/tap.motion3.json", "Name": "tap"}]
            },
            "Physics": "model.physics3.json",
            "Pose": "model.pose3.json",
            "DisplayInfo": "model.cdi3.json"
        }
    }))
    .unwrap()
}
