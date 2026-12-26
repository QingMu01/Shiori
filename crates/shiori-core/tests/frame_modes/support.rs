use super::*;

pub(crate) struct Workspace {
    pub(crate) _tmp: TempDir,
    pub(crate) library: PathBuf,
    pub(crate) runtime: PathBuf,
    pub(crate) log: PathBuf,
    pub(crate) root: PathBuf,
}

pub(crate) fn make_workspace() -> Workspace {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let root = tmp.path().join("samples");
    fs::create_dir_all(&root).expect("samples root");
    Workspace {
        _tmp: tmp,
        library,
        runtime,
        log,
        root,
    }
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

pub(crate) fn get_asset(admin: &mut ApiClient, asset_id: &str) -> shiori_api::AssetView {
    admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_id.to_string(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets.get")
        .items[0]
        .asset
        .clone()
        .unwrap()
}

pub(crate) fn pattern_rgba(width: u32, height: u32, seed: u32) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let r = ((x * 7 + y * 3 + seed * 11) % 241) as u8;
            let g = ((x * 5 + y * 11 + seed * 13) % 241) as u8;
            let b = ((x * 13 + y * 17 + seed * 19) % 241) as u8;
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    rgba
}

pub(crate) fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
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

pub(crate) fn write_png(root: &Path, relative: &str, width: u32, height: u32, rgba: &[u8]) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, encode_png(width, height, rgba)).expect("write png");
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

pub(crate) fn raw_crop_rgba(rgba: &[u8], width: u32, rect: Rect) -> Vec<u8> {
    let mut out = Vec::with_capacity((rect.width * rect.height * 4) as usize);
    for row in 0..rect.height {
        let start = (((rect.y + row) as usize) * (width as usize) + rect.x as usize) * 4;
        out.extend_from_slice(&rgba[start..start + rect.width as usize * 4]);
    }
    out
}

pub(crate) fn raw_crop_sha256(rgba: &[u8], width: u32, rect: Rect) -> String {
    shiori_core::process::auth::sha256_hex(raw_crop_rgba(rgba, width, rect))
}

pub(crate) fn compose_expected_canvas(
    rgba: &[u8],
    width: u32,
    rect: Rect,
    rotated: bool,
    trim: Option<Rect>,
    display_width: u32,
    display_height: u32,
) -> Vec<u8> {
    let mut canvas = vec![0u8; (display_width * display_height * 4) as usize];
    let offset_x = trim.map(|t| t.x).unwrap_or(0);
    let offset_y = trim.map(|t| t.y).unwrap_or(0);
    for y in 0..rect.height {
        for x in 0..rect.width {
            let src = pixel_at(rgba, width, rect.x + x, rect.y + y);
            let (dx, dy) = if rotated {
                (rect.height - 1 - y, x)
            } else {
                (x, y)
            };
            let index = (((offset_y + dy) as usize) * (display_width as usize)
                + (offset_x + dx) as usize)
                * 4;
            canvas[index..index + 4].copy_from_slice(&src);
        }
    }
    canvas
}

pub(crate) fn frame_spec(key: &str, rect: Option<Rect>) -> FrameSpec {
    FrameSpec {
        key: key.to_string(),
        source_file: None,
        source_file_ordinal: None,
        rect,
        rotated: None,
        trim: None,
        source_size: None,
        pivot: None,
        empty: None,
    }
}

pub(crate) fn sequence_spec(
    name: &str,
    frames: &[&str],
    fps: Option<f64>,
    durations: Option<Vec<u32>>,
    loop_play: bool,
) -> SequenceSpec {
    SequenceSpec {
        name: name.to_string(),
        frames: frames.iter().map(|key| key.to_string()).collect(),
        fps,
        frame_durations_ms: durations,
        loop_play,
        pivot: None,
    }
}

pub(crate) fn frame_structure(
    mode: FrameStructureMode,
    frames: Option<Vec<FrameSpec>>,
    sequences: Option<Vec<SequenceSpec>>,
) -> FrameStructureSpec {
    FrameStructureSpec {
        mode,
        grid: None,
        empty_keys: None,
        frames,
        sequences,
    }
}

pub(crate) fn manifest_item(
    source: &str,
    files: Option<Vec<FileSpec>>,
    frame_structure: FrameStructureSpec,
) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files,
        metadata: Some(MetadataFields {
            title: Some("帧模式测试".to_string()),
            ..MetadataFields::default()
        }),
        frame_structure: Some(frame_structure),
        placement: None,
    }
}

pub(crate) fn start_core(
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

pub(crate) fn start_core_default(
    library: &Path,
    runtime: &Path,
    log: &Path,
) -> (CoreServer, ApiClient) {
    start_core(library, runtime, log, &[])
}
