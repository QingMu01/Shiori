use super::*;

pub(crate) const TEST_CLOCK: &str = "2026-12-23T12:00:00Z";

pub(crate) struct Workspace {
    pub(crate) _tmp: TempDir,
    pub(crate) library: PathBuf,
    pub(crate) runtime: PathBuf,
    pub(crate) log: PathBuf,
    pub(crate) root: PathBuf,
    pub(crate) envs: Vec<(String, String)>,
    pub(crate) proc: Option<CoreServer>,
    pub(crate) admin: ApiClient,
}

impl Workspace {
    pub(crate) fn start() -> Self {
        Self::start_env(&[])
    }

    pub(crate) fn start_env(extra_envs: &[(&str, &str)]) -> Self {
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
        let (proc, admin) = CoreServer::start(
            &shiori_testkit::shiori_core_bin!(),
            &library,
            &runtime,
            &log,
            &borrowed,
        );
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

    pub(crate) fn stop(&mut self) {
        if let Some(mut process) = self.proc.take() {
            process.stop();
        }
    }

    pub(crate) fn restart(&mut self) {
        self.stop();
        let borrowed: Vec<(&str, &str)> = self
            .envs
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let (process, admin) = CoreServer::start(
            &shiori_testkit::shiori_core_bin!(),
            &self.library,
            &self.runtime,
            &self.log,
            &borrowed,
        );
        self.proc = Some(process);
        self.admin = admin;
    }

    pub(crate) fn write(&self, relative: &str, bytes: &[u8]) {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, bytes).expect("write root file");
    }

    pub(crate) fn add_root(&mut self) -> String {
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

    pub(crate) fn plan(&mut self, items: Vec<ImportManifestItem>) -> ImportPlanResult {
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

    pub(crate) fn wait_job(&mut self, job_id: &str) -> JobView {
        shiori_testkit::wait::wait_job_terminal(&mut self.admin, job_id)
    }

    pub(crate) fn commit_plan(&mut self, plan: &ImportPlanResult) -> JobView {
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

    pub(crate) fn get_asset(&mut self, asset_id: &str) -> AssetView {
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

pub(crate) fn item(source: &str) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files: None,
        metadata: None,
        placement: None,
        frame_structure: None,
    }
}

pub(crate) fn item_with_title(source: &str, title: &str) -> ImportManifestItem {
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

pub(crate) fn item_with_files(source: &str, files: Vec<(&str, &str, &str)>) -> ImportManifestItem {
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

pub(crate) fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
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

pub(crate) fn texture_png(width: u32, height: u32) -> Vec<u8> {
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

pub(crate) struct ZipEntrySpec<'a> {
    pub(crate) name: &'a str,
    pub(crate) data: &'a [u8],
    pub(crate) flags: u16,
    pub(crate) method: u16,
    pub(crate) compressed_size: Option<u32>,
    pub(crate) uncompressed_size: Option<u32>,
    pub(crate) external_attrs: u32,
    pub(crate) version_made_by: u16,
}

impl<'a> ZipEntrySpec<'a> {
    pub(crate) fn file(name: &'a str, data: &'a [u8]) -> Self {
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

pub(crate) fn build_zip(entries: &[ZipEntrySpec<'_>]) -> Vec<u8> {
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

pub(crate) fn build_pdf() -> Vec<u8> {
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

pub(crate) fn copy_dir_recursive(src: &Path, dst: &Path) {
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

pub(crate) type FrameGeometry = (String, Rect, Option<bool>, Option<Rect>, Option<Point>);

// ---------------------------------------------------------------------------
// Atlas / engine formats
// ---------------------------------------------------------------------------

pub(crate) fn write_atlas_fixtures(ws: &Workspace) {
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

pub(crate) fn rehash_backup_manifest(backup_dir: &Path, mutate: impl FnOnce(&mut Value)) {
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

impl Drop for Workspace {
    fn drop(&mut self) {
        self.stop();
    }
}
