//! Deterministic synthetic samples A-D used across tests and fixtures.
//!
//! The expected values and judgment rules are documented in
//! `docs/contracts/core-api.md`. Generation uses fixed arithmetic only, so the
//! same source bytes are produced on every platform and run. The module has
//! no dependency on wall-clock time or randomness.

use std::fmt;
use std::path::{Path, PathBuf};

use shiori_api::{
    AssetClass, FrameOrder, FrameStructureMode, FrameStructureSpec, GridSpec, ImportManifest,
    ImportManifestItem, MetadataFields, SequenceSpec,
};

pub const ATLAS_WIDTH: u32 = 256;
pub const ATLAS_HEIGHT: u32 = 128;
pub const CELL_WIDTH: u32 = 64;
pub const CELL_HEIGHT: u32 = 64;
pub const GRID_COLUMNS: u32 = 4;
pub const GRID_ROWS: u32 = 2;
pub const ATLAS_SLOT_COUNT: u32 = 8;
pub const ATLAS_EMPTY_KEY: &str = "f07";
pub const ATLAS_FPS: f64 = 12.0;
pub const STATIC_WIDTH: u32 = 64;
pub const STATIC_HEIGHT: u32 = 64;
pub const SAMPLE_FILENAME: &str = "upward_burst.png";
pub const SAMPLE_TITLE: &str = "向上爆发";

#[derive(Debug)]
pub enum SampleError {
    Io(std::io::Error),
    Encode(String),
}

impl fmt::Display for SampleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SampleError::Io(error) => write!(f, "sample I/O error: {error}"),
            SampleError::Encode(message) => write!(f, "sample PNG encode error: {message}"),
        }
    }
}

impl std::error::Error for SampleError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SampleError::Io(error) => Some(error),
            SampleError::Encode(_) => None,
        }
    }
}

impl From<std::io::Error> for SampleError {
    fn from(error: std::io::Error) -> Self {
        SampleError::Io(error)
    }
}

/// Sample identifiers for the fixed A-D fixture set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SampleCode {
    A,
    B,
    C,
    D,
}

impl SampleCode {
    pub const ALL: [SampleCode; 4] = [SampleCode::A, SampleCode::B, SampleCode::C, SampleCode::D];

    pub fn as_str(self) -> &'static str {
        match self {
            SampleCode::A => "A",
            SampleCode::B => "B",
            SampleCode::C => "C",
            SampleCode::D => "D",
        }
    }

    /// Relative to an authorized import root. All samples share the same base
    /// filename; A/B/C bytes are identical while D is an independent static
    /// image.
    pub fn relative_path(self) -> &'static str {
        match self {
            SampleCode::A => "a/upward_burst.png",
            SampleCode::B => "b/upward_burst.png",
            SampleCode::C => "c/upward_burst.png",
            SampleCode::D => "d/upward_burst.png",
        }
    }

    pub fn directory(self) -> &'static str {
        match self {
            SampleCode::A => "a",
            SampleCode::B => "b",
            SampleCode::C => "c",
            SampleCode::D => "d",
        }
    }
}

pub fn atlas_sequence_frames(include_empty: bool) -> Vec<String> {
    let last = if include_empty { 7 } else { 6 };
    (0..=last).map(|index| format!("f{index:02}")).collect()
}

/// Metadata shared by A/B/C; D keeps the same title and tags as a lexical
/// distractor so filters must reject it.
pub fn sample_metadata(code: SampleCode) -> MetadataFields {
    match code {
        SampleCode::A | SampleCode::B | SampleCode::C => MetadataFields {
            title: Some(SAMPLE_TITLE.to_string()),
            summary: Some("灰白能量从下向上展开的序列".to_string()),
            description: Some("向上爆发系列，灰白能量从底部向上展开。".to_string()),
            tags: vec![
                "向上爆发".to_string(),
                "灰白".to_string(),
                "爆发".to_string(),
            ],
            ..MetadataFields::default()
        },
        SampleCode::D => MetadataFields {
            title: Some(SAMPLE_TITLE.to_string()),
            summary: Some("向上爆发静态图".to_string()),
            description: Some("同名静态图，图案从下向上展开，全部不透明。".to_string()),
            tags: vec![
                "向上爆发".to_string(),
                "灰白".to_string(),
                "爆发".to_string(),
            ],
            ..MetadataFields::default()
        },
    }
}

pub fn grid_spec() -> GridSpec {
    GridSpec {
        columns: GRID_COLUMNS,
        rows: GRID_ROWS,
        origin: [0, 0],
        cell: [CELL_WIDTH, CELL_HEIGHT],
        gap: [0, 0],
        order: FrameOrder::RowMajor,
    }
}

pub fn sample_frame_structure(code: SampleCode) -> FrameStructureSpec {
    match code {
        SampleCode::A | SampleCode::B | SampleCode::C => FrameStructureSpec {
            mode: FrameStructureMode::Grid,
            grid: Some(grid_spec()),
            empty_keys: Some(vec![ATLAS_EMPTY_KEY.to_string()]),
            frames: None,
            sequences: Some(vec![SequenceSpec {
                name: "default".to_string(),
                frames: atlas_sequence_frames(code == SampleCode::B),
                fps: Some(ATLAS_FPS),
                frame_durations_ms: None,
                loop_play: code == SampleCode::C,
                pivot: None,
            }]),
        },
        SampleCode::D => FrameStructureSpec {
            mode: FrameStructureMode::Single,
            grid: None,
            empty_keys: None,
            frames: None,
            sequences: None,
        },
    }
}

pub fn sample_asset_class(code: SampleCode) -> AssetClass {
    match code {
        SampleCode::A | SampleCode::B | SampleCode::C => AssetClass::FrameSequence,
        SampleCode::D => AssetClass::StaticImage,
    }
}

pub fn sample_manifest_item(code: SampleCode) -> ImportManifestItem {
    ImportManifestItem {
        source: code.relative_path().to_string(),
        files: None,
        metadata: Some(sample_metadata(code)),
        placement: None,
        frame_structure: Some(sample_frame_structure(code)),
    }
}

/// Manifest importing A, B, C and D in that order.
pub fn sample_manifest() -> ImportManifest {
    ImportManifest {
        items: SampleCode::ALL
            .iter()
            .map(|code| sample_manifest_item(*code))
            .collect(),
    }
}

/// Raw straight-alpha RGBA8 pixels for the 256x128 atlas source shared by
/// A/B/C. Slot f07 is fully transparent (the confirmed empty slot).
pub fn atlas_rgba() -> Vec<u8> {
    let mut rgba = vec![0u8; (ATLAS_WIDTH * ATLAS_HEIGHT * 4) as usize];
    for slot in 0..ATLAS_SLOT_COUNT {
        if slot == 7 {
            continue;
        }
        let cell = burst_cell(slot);
        let column = slot % GRID_COLUMNS;
        let row = slot / GRID_COLUMNS;
        let cell_x = (column * CELL_WIDTH) as usize;
        let cell_y = (row * CELL_HEIGHT) as usize;
        for y in 0..CELL_HEIGHT as usize {
            let src_start = y * CELL_WIDTH as usize * 4;
            let dst_start = ((cell_y + y) * ATLAS_WIDTH as usize + cell_x) * 4;
            rgba[dst_start..dst_start + CELL_WIDTH as usize * 4]
                .copy_from_slice(&cell[src_start..src_start + CELL_WIDTH as usize * 4]);
        }
    }
    rgba
}

/// Raw straight-alpha RGBA8 pixels for the 64x64 static D image; alpha is 255
/// for every pixel even though the PNG has an alpha channel.
pub fn static_rgba() -> Vec<u8> {
    static_cell()
}

pub fn source_rgba(code: SampleCode) -> Vec<u8> {
    match code {
        SampleCode::A | SampleCode::B | SampleCode::C => atlas_rgba(),
        SampleCode::D => static_rgba(),
    }
}

pub fn atlas_png() -> Result<Vec<u8>, SampleError> {
    encode_png(ATLAS_WIDTH, ATLAS_HEIGHT, &atlas_rgba())
}

pub fn static_png() -> Result<Vec<u8>, SampleError> {
    encode_png(STATIC_WIDTH, STATIC_HEIGHT, &static_rgba())
}

pub fn source_png(code: SampleCode) -> Result<Vec<u8>, SampleError> {
    match code {
        SampleCode::A | SampleCode::B | SampleCode::C => atlas_png(),
        SampleCode::D => static_png(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenSample {
    pub code: SampleCode,
    pub relative_path: String,
    pub path: PathBuf,
    pub byte_len: usize,
}

/// Writes the four sample source files under `root` (`a/`, `b/`, `c/`, `d/`
/// each containing the same base filename). Callers pass a temporary test
/// directory or a `.scratch/` directory.
pub fn write_sample_tree(root: &Path) -> Result<Vec<WrittenSample>, SampleError> {
    let atlas = atlas_png()?;
    let static_image = static_png()?;
    let mut written = Vec::with_capacity(SampleCode::ALL.len());
    for code in SampleCode::ALL {
        let relative_path = code.relative_path();
        let path = root.join(relative_path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = if code == SampleCode::D {
            &static_image
        } else {
            &atlas
        };
        std::fs::write(&path, bytes)?;
        written.push(WrittenSample {
            code,
            relative_path: relative_path.to_string(),
            path,
            byte_len: bytes.len(),
        });
    }
    Ok(written)
}

fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, SampleError> {
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|error| SampleError::Encode(error.to_string()))?;
        writer
            .write_image_data(rgba)
            .map_err(|error| SampleError::Encode(error.to_string()))?;
    }
    Ok(output)
}

// Integer-only drawing keeps pixel values bit-identical across platforms.
// Cells f00..f06 are a gray-white burst that rises and expands; f07 is the
// confirmed transparent empty slot.
fn burst_cell(frame: u32) -> Vec<u8> {
    let mut cell = vec![0u8; (CELL_WIDTH * CELL_HEIGHT * 4) as usize];
    let center_y = 52 - frame as i32 * 6;
    let center_y2 = center_y * 2;
    let radius = 7 + frame as i32;
    let radius2 = (2 * radius) * (2 * radius);
    let spike_len2 = 2 * radius + 2;
    for y in 0..CELL_HEIGHT as i32 {
        for x in 0..CELL_WIDTH as i32 {
            let dx2 = 2 * x + 1 - 63;
            let dy2 = 2 * y + 1 - center_y2;
            let dist2 = dx2 * dx2 + dy2 * dy2;
            let spike_v = dx2.abs() <= 2 && dy2.abs() <= spike_len2;
            let spike_h = dy2.abs() <= 2 && dx2.abs() <= spike_len2;
            if dist2 > radius2 && !spike_v && !spike_h {
                continue;
            }
            let level = if spike_v || spike_h || dist2 <= radius2 / 4 {
                255
            } else if dist2 <= (3 * radius2) / 4 {
                225
            } else {
                175
            };
            let index = ((y as usize) * CELL_WIDTH as usize + x as usize) * 4;
            cell[index] = level;
            cell[index + 1] = level;
            cell[index + 2] = level;
            cell[index + 3] = 255;
        }
    }
    cell
}

fn static_cell() -> Vec<u8> {
    let mut cell = vec![0u8; (STATIC_WIDTH * STATIC_HEIGHT * 4) as usize];
    let radius2 = 32 * 32;
    for y in 0..STATIC_HEIGHT as i32 {
        for x in 0..STATIC_WIDTH as i32 {
            let dx2 = 2 * x + 1 - 63;
            let dy2 = 2 * y + 1 - 63;
            let dist2 = dx2 * dx2 + dy2 * dy2;
            let spike_v = dx2.abs() <= 2 && dy2.abs() <= 34;
            let spike_h = dy2.abs() <= 2 && dx2.abs() <= 34;
            let level = if spike_v || spike_h || dist2 <= radius2 / 4 {
                252
            } else if dist2 <= radius2 {
                205
            } else {
                110 + ((x * 3 + y * 5) % 80) as u8
            };
            let index = ((y as usize) * STATIC_WIDTH as usize + x as usize) * 4;
            cell[index] = level;
            cell[index + 1] = level;
            cell[index + 2] = level;
            cell[index + 3] = 255;
        }
    }
    cell
}
