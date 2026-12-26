use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use shiori_api::{
    FrameOrder, FrameStructureMode, FrameStructureSpec, GridSpec, ImportManifest,
    ImportManifestItem, MetadataFields, SequenceSpec,
};

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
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

pub fn atlas_png() -> Vec<u8> {
    let mut rgba = vec![0u8; (256 * 128 * 4) as usize];
    for slot in 0..7u32 {
        let column = slot % 4;
        let row = slot / 4;
        for y in 0..64u32 {
            for x in 0..64u32 {
                if (x + y + slot) % 5 == 0 {
                    continue;
                }
                let px = (column * 64 + x) as usize;
                let py = (row * 64 + y) as usize;
                let index = (py * 256 + px) * 4;
                let level = 160 + ((slot * 11 + x + y) % 90) as u8;
                rgba[index] = level;
                rgba[index + 1] = level;
                rgba[index + 2] = level;
                rgba[index + 3] = 255;
            }
        }
    }
    encode_png(256, 128, &rgba)
}

pub fn static_png() -> Vec<u8> {
    let mut rgba = vec![0u8; (64 * 64 * 4) as usize];
    for y in 0..64u32 {
        for x in 0..64u32 {
            let index = ((y * 64 + x) * 4) as usize;
            let level = 100 + ((x * 3 + y * 5) % 140) as u8;
            rgba[index] = level;
            rgba[index + 1] = level;
            rgba[index + 2] = level;
            rgba[index + 3] = 255;
        }
    }
    encode_png(64, 64, &rgba)
}

pub struct SampleSet {
    pub root: PathBuf,
    pub atlas_sha256: String,
    pub atlas_len: usize,
    pub d_sha256: String,
    pub d_len: usize,
    pub manifest: ImportManifest,
    pub manifest_path: PathBuf,
}

fn sample_metadata(static_image: bool) -> MetadataFields {
    MetadataFields {
        title: Some("向上爆发".to_string()),
        summary: Some(if static_image {
            "向上爆发静态图".to_string()
        } else {
            "灰白能量从下向上展开的序列".to_string()
        }),
        description: Some("向上爆发系列，灰白能量从底部向上展开。".to_string()),
        tags: vec![
            "向上爆发".to_string(),
            "灰白".to_string(),
            "爆发".to_string(),
        ],
        ..MetadataFields::default()
    }
}

fn grid_structure(frames: usize, loop_play: bool) -> FrameStructureSpec {
    FrameStructureSpec {
        mode: FrameStructureMode::Grid,
        grid: Some(GridSpec {
            columns: 4,
            rows: 2,
            origin: [0, 0],
            cell: [64, 64],
            gap: [0, 0],
            order: FrameOrder::RowMajor,
        }),
        empty_keys: Some(vec!["f07".to_string()]),
        frames: None,
        sequences: Some(vec![SequenceSpec {
            name: "default".to_string(),
            frames: (0..frames).map(|index| format!("f{index:02}")).collect(),
            fps: Some(12.0),
            frame_durations_ms: None,
            loop_play,
            pivot: None,
        }]),
    }
}

pub fn write_samples(root: &Path) -> SampleSet {
    let atlas = atlas_png();
    let static_image = static_png();
    let atlas_sha256 = sha256_hex(&atlas);
    let d_sha256 = sha256_hex(&static_image);
    for (code, bytes) in [
        ("a", &atlas),
        ("b", &atlas),
        ("c", &atlas),
        ("d", &static_image),
    ] {
        let dir = root.join(code);
        fs::create_dir_all(&dir).expect("sample dir");
        fs::write(dir.join("upward_burst.png"), bytes).expect("sample write");
    }
    let single = FrameStructureSpec {
        mode: FrameStructureMode::Single,
        grid: None,
        empty_keys: None,
        sequences: None,
        frames: None,
    };
    let items = vec![
        ImportManifestItem {
            source: "a/upward_burst.png".to_string(),
            metadata: Some(sample_metadata(false)),
            frame_structure: Some(grid_structure(7, false)),
            files: None,
            placement: None,
        },
        ImportManifestItem {
            source: "b/upward_burst.png".to_string(),
            metadata: Some(sample_metadata(false)),
            frame_structure: Some(grid_structure(8, false)),
            files: None,
            placement: None,
        },
        ImportManifestItem {
            source: "c/upward_burst.png".to_string(),
            metadata: Some(sample_metadata(false)),
            frame_structure: Some(grid_structure(7, true)),
            files: None,
            placement: None,
        },
        ImportManifestItem {
            source: "d/upward_burst.png".to_string(),
            metadata: Some(sample_metadata(true)),
            frame_structure: Some(single),
            files: None,
            placement: None,
        },
    ];
    let manifest = ImportManifest { items };
    let manifest_path = root.parent().unwrap().join("manifest.json");
    fs::write(
        &manifest_path,
        serde_json::to_vec(&manifest).expect("manifest json"),
    )
    .expect("manifest write");
    SampleSet {
        root: root.to_path_buf(),
        atlas_sha256,
        atlas_len: atlas.len(),
        d_sha256,
        d_len: static_image.len(),
        manifest,
        manifest_path,
    }
}
pub fn grid_frame_structure(fps: f64) -> Value {
    json!({
        "mode": "grid",
        "grid": {
            "columns": 4,
            "rows": 2,
            "origin": [0, 0],
            "cell": [64, 64],
            "gap": [0, 0],
            "order": "row_major"
        },
        "empty_keys": ["f07"],
        "sequences": [{
            "name": "default",
            "frames": ["f00", "f01", "f02", "f03", "f04", "f05", "f06"],
            "fps": fps,
            "loop": false
        }]
    })
}

pub fn large_noise_png(width: u32, height: u32) -> Vec<u8> {
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    let mut state: u32 = 0x9E37_79B9;
    for byte in &mut rgba {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        *byte = (state >> 24) as u8;
    }
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().expect("png header");
        writer.write_image_data(&rgba).expect("png data");
    }
    output
}

pub fn write_file(root: &Path, relative: &str, bytes: &[u8]) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent dir");
    }
    fs::write(path, bytes).expect("write file");
}
