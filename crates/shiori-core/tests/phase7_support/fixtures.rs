use super::*;

pub(crate) const MEDIA_FPS: u32 = 25;
pub(crate) const MEDIA_FRAMES: usize = 100;
pub(crate) const MEDIA_WIDTH: u32 = 16;
pub(crate) const MEDIA_HEIGHT: u32 = 16;
pub(crate) const MEDIA_AUDIO_MS: u64 = 4_000;

pub(crate) fn metadata_fields(
    title: &str,
    summary: &str,
    description: &str,
    series: &str,
    tags: &[&str],
) -> MetadataFields {
    MetadataFields {
        title: Some(title.to_string()),
        summary: Some(summary.to_string()),
        description: Some(description.to_string()),
        category: Some("特效".to_string()),
        series: Some(series.to_string()),
        tags: tags.iter().map(|tag| (*tag).to_string()).collect(),
        ..MetadataFields::default()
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

pub(crate) fn item_with(
    source: &str,
    placement: Option<&str>,
    metadata: Option<MetadataFields>,
    frame_structure: Option<FrameStructureSpec>,
    files: Option<Vec<FileSpec>>,
) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files,
        metadata,
        placement: placement.map(|path| Placement {
            path: path.to_string(),
        }),
        frame_structure,
    }
}

pub(crate) fn file_spec(role: FileRole, source: &str, name: Option<&str>) -> FileSpec {
    FileSpec {
        role,
        source: source.to_string(),
        name: name.map(str::to_string),
    }
}

pub(crate) fn grid_frame_structure(
    columns: u32,
    rows: u32,
    cell: [u32; 2],
    frames: Vec<&str>,
    fps: f64,
    loop_play: bool,
    empty_keys: Option<Vec<&str>>,
) -> FrameStructureSpec {
    FrameStructureSpec {
        mode: FrameStructureMode::Grid,
        grid: Some(GridSpec {
            columns,
            rows,
            origin: [0, 0],
            cell,
            gap: [0, 0],
            order: FrameOrder::RowMajor,
        }),
        empty_keys: empty_keys.map(|keys| keys.into_iter().map(str::to_string).collect()),
        frames: None,
        sequences: Some(vec![SequenceSpec {
            name: "default".to_string(),
            frames: frames.into_iter().map(str::to_string).collect(),
            fps: Some(fps),
            frame_durations_ms: None,
            loop_play,
            pivot: None,
        }]),
    }
}

pub(crate) fn single_structure() -> FrameStructureSpec {
    FrameStructureSpec {
        mode: FrameStructureMode::Single,
        grid: None,
        empty_keys: None,
        frames: None,
        sequences: None,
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

pub(crate) fn seeded_png(width: u32, height: u32, seed: u8) -> Vec<u8> {
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    for (index, chunk) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let x = (index as u32) % width;
        let y = (index as u32) / width;
        let seed32 = u32::from(seed);
        chunk[0] = (x.wrapping_mul(17).wrapping_add(seed32) % 256) as u8;
        chunk[1] = (y.wrapping_mul(23).wrapping_add(seed32) % 256) as u8;
        chunk[2] = 128u8.wrapping_add(seed);
        chunk[3] = if (x + y + seed32).is_multiple_of(7) {
            0
        } else {
            255
        };
    }
    encode_png(width, height, &rgba)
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
// Provider stub
// ---------------------------------------------------------------------------

pub(crate) fn write_wav(
    path: &Path,
    sample_rate: u32,
    duration_ms: u64,
    bursts: &[(u64, u64, f64)],
) {
    let total = (u64::from(sample_rate) * duration_ms / 1000) as usize;
    let mut samples = Vec::with_capacity(total);
    for index in 0..total {
        let ms = index as f64 * 1000.0 / f64::from(sample_rate);
        let mut value = 0.0f64;
        for (start_ms, end_ms, freq) in bursts {
            if ms >= *start_ms as f64 && ms < *end_ms as f64 {
                let t = index as f64 / f64::from(sample_rate);
                value = (2.0 * std::f64::consts::PI * freq * t).sin() * 0.38;
            }
        }
        samples.push((value * 32767.0) as i16);
    }
    let data_len = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
}

pub(crate) fn media_frame_pixels(index: usize) -> Vec<u8> {
    let scene = (20..40).contains(&index) || (60..80).contains(&index);
    let mut pixels = Vec::with_capacity((MEDIA_WIDTH * MEDIA_HEIGHT * 4) as usize);
    if scene {
        for position in 0..(MEDIA_WIDTH * MEDIA_HEIGHT) {
            if position == 0 {
                pixels.extend_from_slice(&[10, 20, 250, 255]);
            } else {
                pixels.extend_from_slice(&[180, 40, 40, 255]);
            }
        }
    } else {
        let color = if index < 20 {
            [10u8, 10, 10, 255]
        } else if (40..60).contains(&index) {
            [10, 180, 10, 255]
        } else if (80..100).contains(&index) {
            [200, 200, 10, 255]
        } else {
            [30, 60, 90, 255]
        };
        for _ in 0..(MEDIA_WIDTH * MEDIA_HEIGHT) {
            pixels.extend_from_slice(&color);
        }
    }
    pixels
}

pub(crate) fn generate_av_clip(video_path: &Path, audio_bursts: &[(u64, u64, f64)]) {
    if let Some(parent) = video_path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let raw_path = video_path.with_extension("raw");
    let wav_path = video_path.with_extension("wav");
    let mut raw = Vec::with_capacity(MEDIA_FRAMES * (MEDIA_WIDTH * MEDIA_HEIGHT * 4) as usize);
    for index in 0..MEDIA_FRAMES {
        raw.extend_from_slice(&media_frame_pixels(index));
    }
    fs::write(&raw_path, &raw).unwrap();
    write_wav(&wav_path, 16_000, MEDIA_AUDIO_MS, audio_bursts);
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
        ])
        .arg(format!("{MEDIA_WIDTH}x{MEDIA_HEIGHT}"))
        .args(["-r"])
        .arg(MEDIA_FPS.to_string())
        .arg("-i")
        .arg(&raw_path)
        .arg("-i")
        .arg(&wav_path)
        .args([
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-c:v",
            "ffv1",
            "-pix_fmt",
            "rgba",
            "-c:a",
            "pcm_s16le",
            "-t",
        ])
        .arg(format!("{:.3}", MEDIA_AUDIO_MS as f64 / 1000.0))
        .arg(video_path)
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg failed to encode AV clip");
    let _ = fs::remove_file(&raw_path);
    let _ = fs::remove_file(&wav_path);
}

pub(crate) fn sidecar_srt(first: &str, second: &str) -> String {
    format!(
        "1\n00:00:00,500 --> 00:00:01,200\n{first}\n\n2\n00:00:02,500 --> 00:00:03,100\n{second}\n"
    )
}

pub(crate) const MEDIA_AUDIO_MS_TOTAL: u64 = MEDIA_AUDIO_MS;

// ---------------------------------------------------------------------------
// Model fixtures
// ---------------------------------------------------------------------------

pub(crate) fn gltf_json_fixture(texture_path: &str) -> String {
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
    let data_uri = format!(
        "data:application/octet-stream;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&buffer)
    );
    serde_json::to_string_pretty(&json!({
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
        "buffers": [{"uri": data_uri, "byteLength": buffer.len()}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": positions.len()},
            {"buffer": 0, "byteOffset": indices_offset, "byteLength": indices.len()}
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3"},
            {"bufferView": 1, "componentType": 5123, "count": 6, "type": "SCALAR"}
        ]
    }))
    .unwrap()
}

pub(crate) fn spine_fixture_json() -> String {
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

pub(crate) const SPINE_ATLAS_FIXTURE: &str = "page1.png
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
