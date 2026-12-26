use super::*;

#[derive(Clone)]
pub(crate) struct CorpusAsset {
    pub(crate) key: &'static str,
    pub(crate) summary: &'static str,
    pub(crate) relative_path: String,
    pub(crate) metadata: MetadataFields,
    pub(crate) frame_structure: FrameStructureSpec,
}

pub(crate) fn eval_sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub(crate) fn decode_eval_png_rgba(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let decoder = png::Decoder::new(bytes);
    let mut reader = decoder.read_info().expect("eval png header");
    let mut buffer = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buffer).expect("eval png frame");
    assert_eq!(info.color_type, png::ColorType::Rgba);
    assert_eq!(info.bit_depth, png::BitDepth::Eight);
    (
        info.width,
        info.height,
        buffer[..info.buffer_size()].to_vec(),
    )
}

pub(crate) fn crop_eval_rgba(rgba: &[u8], width: u32, rect: Rect) -> Vec<u8> {
    let mut out = Vec::with_capacity((rect.width * rect.height * 4) as usize);
    for row in 0..rect.height {
        let start = (((rect.y + row) as usize) * (width as usize) + rect.x as usize) * 4;
        let len = rect.width as usize * 4;
        out.extend_from_slice(&rgba[start..start + len]);
    }
    out
}

pub(crate) fn corpus_summary(key: &str) -> &'static str {
    match key {
        "n_gray_up_bottom" => {
            "gray-white upward burst anchored at bottom; 7 frames, 12fps, once, transparent"
        }
        "n_red_up" => "red upward burst; color distractor",
        "n_blue_up" => "blue upward burst; color distractor",
        "n_gray_down" => "gray-white downward burst; direction distractor",
        "n_gray_up_top" => "gray-white upward burst anchored at top; position distractor",
        "n_gray_up_8f_loop" => "gray-white upward burst 8 frames looping; timing distractor",
        "n_gray_up_24fps" => "gray-white upward burst 24fps; timing distractor",
        "n_opaque_static" => "opaque gray-white static image; opacity/timing distractor",
        "named_upward" => "向上爆发 named gray-white upward burst",
        "named_en" => "Upward Burst named gray-white upward burst",
        "named_red" => "赤红下坠 named red downward burst",
        "named_series" => "星火系列 named blue asset",
        other => panic!("missing corpus summary for {other}"),
    }
}

pub(crate) fn empty_metadata() -> MetadataFields {
    MetadataFields::default()
}

pub(crate) fn named_metadata(
    title: &str,
    summary: &str,
    description: &str,
    tags: &[&str],
) -> MetadataFields {
    MetadataFields {
        title: Some(title.to_string()),
        summary: Some(summary.to_string()),
        description: Some(description.to_string()),
        tags: tags.iter().map(|tag| (*tag).to_string()).collect(),
        ..MetadataFields::default()
    }
}

pub(crate) fn sequence_structure(
    count: u32,
    fps: f64,
    loop_play: bool,
    single: bool,
) -> FrameStructureSpec {
    if single {
        return FrameStructureSpec {
            mode: FrameStructureMode::Single,
            grid: None,
            empty_keys: None,
            frames: None,
            sequences: None,
        };
    }
    FrameStructureSpec {
        mode: FrameStructureMode::Grid,
        grid: Some(GridSpec {
            columns: count,
            rows: 1,
            origin: [0, 0],
            cell: [64, 64],
            gap: [0, 0],
            order: FrameOrder::RowMajor,
        }),
        empty_keys: None,
        frames: None,
        sequences: Some(vec![SequenceSpec {
            name: "default".to_string(),
            frames: (0..count).map(|index| format!("f{index:02}")).collect(),
            fps: Some(fps),
            frame_durations_ms: None,
            loop_play,
            pivot: None,
        }]),
    }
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

pub(crate) fn write_sequence_png(
    root: &Path,
    relative: &str,
    count: u32,
    color: [u8; 3],
    direction: i32,
    top_position: bool,
    opaque_static: bool,
) -> (u32, u32) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent dir");
    }
    if opaque_static {
        let width = 64u32;
        let height = 64u32;
        let mut rgba = vec![0u8; (width * height * 4) as usize];
        for y in 0..height {
            for x in 0..width {
                let index = ((y * width + x) * 4) as usize;
                let shade = 180u8 + ((x * 3 + y * 5) % 60) as u8;
                rgba[index] = shade;
                rgba[index + 1] = shade;
                rgba[index + 2] = shade;
                rgba[index + 3] = 255;
            }
        }
        fs::write(&path, encode_png(width, height, &rgba)).expect("write png");
        return (width, height);
    }
    let cell = 64u32;
    let width = cell * count;
    let height = cell;
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    let start_y = if top_position {
        18.0
    } else if direction >= 0 {
        52.0
    } else {
        12.0
    };
    let end_y = if top_position {
        8.0
    } else if direction >= 0 {
        12.0
    } else {
        52.0
    };
    for frame in 0..count {
        let progress = if count > 1 {
            frame as f32 / (count - 1) as f32
        } else {
            0.0
        };
        let center_y = start_y + (end_y - start_y) * progress;
        let half = frame.min(count - 1 - frame);
        let radius = (4 + half * 2) as f32;
        let center_x = (cell / 2) as f32;
        let frame_x = frame * cell;
        for y in 0..height {
            for x in 0..cell {
                let dx = x as f32 - center_x;
                let dy = y as f32 - center_y;
                if dx * dx + dy * dy <= radius * radius {
                    let index = ((y * width + frame_x + x) * 4) as usize;
                    let highlight = ((dx + dy).abs() as u8) / 8;
                    rgba[index] = color[0].saturating_sub(highlight / 2);
                    rgba[index + 1] = color[1].saturating_sub(highlight / 2);
                    rgba[index + 2] = color[2].saturating_sub(highlight / 2);
                    rgba[index + 3] = 255;
                }
            }
        }
    }
    fs::write(&path, encode_png(width, height, &rgba)).expect("write png");
    (width, height)
}

#[allow(clippy::type_complexity)]
pub(crate) fn corpus_specs(root: &Path) -> Vec<CorpusAsset> {
    // Neutral assets: empty authoritative metadata; distractors differ in
    // color, direction, position, timing/loop and opacity.
    let definitions: &[(
        &'static str,
        &str,
        [u8; 3],
        i32,
        bool,
        u32,
        f64,
        bool,
        bool,
        bool,
    )] = &[
        (
            "n_gray_up_bottom",
            "neutral/n01.png",
            [235, 235, 235],
            1,
            false,
            7,
            12.0,
            false,
            false,
            false,
        ),
        (
            "n_red_up",
            "neutral/n02.png",
            [220, 48, 48],
            1,
            false,
            7,
            12.0,
            false,
            false,
            false,
        ),
        (
            "n_blue_up",
            "neutral/n03.png",
            [48, 96, 220],
            1,
            false,
            7,
            12.0,
            false,
            false,
            false,
        ),
        (
            "n_gray_down",
            "neutral/n04.png",
            [235, 235, 235],
            -1,
            false,
            7,
            12.0,
            false,
            false,
            false,
        ),
        (
            "n_gray_up_top",
            "neutral/n05.png",
            [235, 235, 235],
            1,
            true,
            7,
            12.0,
            false,
            false,
            false,
        ),
        (
            "n_gray_up_8f_loop",
            "neutral/n06.png",
            [235, 235, 235],
            1,
            false,
            8,
            12.0,
            true,
            false,
            false,
        ),
        (
            "n_gray_up_24fps",
            "neutral/n07.png",
            [235, 235, 235],
            1,
            false,
            7,
            24.0,
            false,
            false,
            false,
        ),
        (
            "n_opaque_static",
            "neutral/n08.png",
            [200, 200, 200],
            1,
            false,
            1,
            12.0,
            false,
            true,
            true,
        ),
    ];
    let mut specs = Vec::new();
    for (key, path, color, direction, top, count, fps, loop_play, opaque, single) in definitions {
        write_sequence_png(root, path, *count, *color, *direction, *top, *opaque);
        specs.push(CorpusAsset {
            key,
            summary: corpus_summary(key),
            relative_path: (*path).to_string(),
            metadata: empty_metadata(),
            frame_structure: sequence_structure(*count, *fps, *loop_play, *single),
        });
    }
    let named: &[(
        &'static str,
        &str,
        MetadataFields,
        [u8; 3],
        i32,
        u32,
        f64,
        bool,
    )] = &[
        (
            "named_upward",
            "named/upward_burst.png",
            named_metadata(
                "向上爆发",
                "灰白能量向上爆发特效，适合角色脚下",
                "向上爆发系列，灰白能量向上展开。",
                &["向上爆发", "灰白", "爆发"],
            ),
            [235, 235, 235],
            1,
            7,
            12.0,
            false,
        ),
        (
            "named_en",
            "named/upward_burst_en.png",
            named_metadata(
                "Upward Burst",
                "Gray white upward burst effect",
                "Upward burst effect for under character feet",
                &["向上爆发", "灰白", "爆发"],
            ),
            [235, 235, 235],
            1,
            4,
            12.0,
            false,
        ),
        (
            "named_red",
            "named/crimson_fall.png",
            named_metadata(
                "赤红下坠",
                "红色向下坠落爆发",
                "赤红下坠受击反馈。",
                &["赤红", "下坠", "受击"],
            ),
            [220, 48, 48],
            -1,
            4,
            12.0,
            true,
        ),
        (
            "named_series",
            "named/starlight.png",
            MetadataFields {
                title: Some("星火".to_string()),
                description: Some("星火系列蓝色特效".to_string()),
                tags: vec!["星火".to_string(), "蓝色".to_string()],
                ..MetadataFields::default()
            },
            [48, 96, 220],
            1,
            4,
            12.0,
            false,
        ),
    ];
    for (key, path, metadata, color, direction, count, fps, loop_play) in named {
        write_sequence_png(root, path, *count, *color, *direction, false, false);
        specs.push(CorpusAsset {
            key,
            summary: corpus_summary(key),
            relative_path: (*path).to_string(),
            metadata: metadata.clone(),
            frame_structure: sequence_structure(*count, *fps, *loop_play, false),
        });
    }
    specs
}
