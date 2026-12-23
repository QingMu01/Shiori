use std::collections::BTreeMap;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use shiori_api::{Rect, Size};
use shiori_core::samples::*;

const EXPECTATIONS_JSON: &str = include_str!("fixtures/sample_expectations.json");

#[derive(Debug, Deserialize)]
struct Expectations {
    samples: Vec<SampleExpectation>,
    source_hash_equality: Vec<String>,
    checked_frames: BTreeMap<String, Rect>,
    search_scenario: SearchScenario,
}

#[derive(Debug, Deserialize)]
struct SampleExpectation {
    code: String,
    relative_path: String,
    filename: String,
    asset_class: String,
    source_sha256: String,
    source_size_bytes: u64,
    source_width: u32,
    source_height: u32,
    has_alpha_channel: bool,
    total_pixel_count: u64,
    transparent_pixel_count: u64,
    is_fully_opaque: bool,
    frame_structure_mode: String,
    slot_count: u32,
    frame_size: Size,
    empty_keys: Vec<String>,
    frames: Vec<FrameExpectation>,
    sequences: Vec<SequenceExpectation>,
    judgment: String,
    exclusion_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FrameExpectation {
    key: String,
    rect: Rect,
    empty: bool,
    pixel_sha256: String,
}

#[derive(Debug, Deserialize)]
struct SequenceExpectation {
    name: String,
    frames: Vec<String>,
    fps: f64,
    #[serde(rename = "loop")]
    loop_play: bool,
}

#[derive(Debug, Deserialize)]
struct SearchScenario {
    query: String,
    filters: ScenarioFilters,
    expected: BTreeMap<String, ExpectedDecision>,
}

#[derive(Debug, Deserialize)]
struct ScenarioFilters {
    transparent: bool,
    cell_size: Size,
    playback_frame_count: u32,
    fps: f64,
    #[serde(rename = "loop")]
    loop_play: bool,
}

#[derive(Debug, Deserialize)]
struct ExpectedDecision {
    matches: bool,
    failed_conditions: Vec<String>,
}

fn load_expectations() -> Expectations {
    serde_json::from_str(EXPECTATIONS_JSON).expect("sample expectations fixture must parse")
}

fn parse_code(code: &str) -> SampleCode {
    match code {
        "A" => SampleCode::A,
        "B" => SampleCode::B,
        "C" => SampleCode::C,
        "D" => SampleCode::D,
        other => panic!("unknown sample code {other}"),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn expectation_for<'a>(expectations: &'a Expectations, code: &str) -> &'a SampleExpectation {
    expectations
        .samples
        .iter()
        .find(|sample| sample.code == code)
        .unwrap_or_else(|| panic!("missing expectation for {code}"))
}

fn decode_png(bytes: &[u8]) -> (u32, u32, png::ColorType, png::BitDepth, Vec<u8>) {
    let decoder = png::Decoder::new(bytes);
    let mut reader = decoder.read_info().expect("valid PNG header");
    let mut buffer = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buffer).expect("valid PNG frame");
    let pixels = buffer[..info.buffer_size()].to_vec();
    (
        info.width,
        info.height,
        info.color_type,
        info.bit_depth,
        pixels,
    )
}

fn crop_rgba(source: &[u8], source_width: u32, rect: Rect) -> Vec<u8> {
    let mut out = Vec::with_capacity((rect.width * rect.height * 4) as usize);
    for row in 0..rect.height {
        let start = (((rect.y + row) * source_width + rect.x) * 4) as usize;
        let len = (rect.width * 4) as usize;
        out.extend_from_slice(&source[start..start + len]);
    }
    out
}

fn alpha_facts(rgba: &[u8]) -> (u64, u64, bool) {
    let total = (rgba.len() / 4) as u64;
    let transparent = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[3] < 255)
        .count() as u64;
    (total, transparent, transparent == 0)
}

#[test]
fn samples_are_deterministic_and_match_source_expectations() {
    let expectations = load_expectations();
    assert_eq!(expectations.samples.len(), 4);

    let atlas_one = atlas_png().expect("atlas encodes");
    let atlas_two = atlas_png().expect("atlas encodes twice");
    assert_eq!(atlas_one, atlas_two, "atlas bytes must be deterministic");
    let static_one = static_png().expect("static encodes");
    let static_two = static_png().expect("static encodes twice");
    assert_eq!(static_one, static_two, "static bytes must be deterministic");
    assert_ne!(atlas_one, static_one);

    let mut hashes = BTreeMap::new();
    for sample in &expectations.samples {
        let code = parse_code(&sample.code);
        let png = source_png(code).expect("sample encodes");
        assert_eq!(png.len() as u64, sample.source_size_bytes);
        assert_eq!(sha256_hex(&png), sample.source_sha256);
        assert_eq!(code.relative_path(), sample.relative_path);
        assert_eq!(SAMPLE_FILENAME, sample.filename);
        assert_eq!(SAMPLE_TITLE, "向上爆发");
        assert_eq!(
            sample.asset_class,
            match sample_asset_class(code) {
                shiori_api::AssetClass::StaticImage => "static_image",
                shiori_api::AssetClass::FrameSequence => "frame_sequence",
                shiori_api::AssetClass::Document => "document",
                shiori_api::AssetClass::TimedMedia => "timed_media",
                shiori_api::AssetClass::Model => "model",
                shiori_api::AssetClass::Bundle => "bundle",
                shiori_api::AssetClass::Opaque => "opaque",
            }
        );
        hashes.insert(sample.code.clone(), sha256_hex(&png));

        let (width, height, color_type, bit_depth, decoded) = decode_png(&png);
        assert_eq!(width, sample.source_width);
        assert_eq!(height, sample.source_height);
        assert_eq!(color_type, png::ColorType::Rgba);
        assert_eq!(bit_depth, png::BitDepth::Eight);
        assert_eq!(decoded, source_rgba(code));
        let has_alpha_channel = matches!(
            color_type,
            png::ColorType::Rgba | png::ColorType::GrayscaleAlpha
        );
        assert_eq!(has_alpha_channel, sample.has_alpha_channel);
        let (total, transparent, fully_opaque) = alpha_facts(&decoded);
        assert_eq!(total, sample.total_pixel_count);
        assert_eq!(transparent, sample.transparent_pixel_count);
        assert_eq!(fully_opaque, sample.is_fully_opaque);

        match code {
            SampleCode::A | SampleCode::B | SampleCode::C => {
                assert_eq!(png, atlas_one);
                assert_eq!(width, ATLAS_WIDTH);
                assert_eq!(height, ATLAS_HEIGHT);
                assert!(sample.has_alpha_channel);
                assert!(transparent > 0);
                assert!(!sample.is_fully_opaque);
            }
            SampleCode::D => {
                assert_eq!(png, static_one);
                assert_eq!(width, STATIC_WIDTH);
                assert_eq!(height, STATIC_HEIGHT);
                assert!(sample.has_alpha_channel, "RGBA static has an alpha channel");
                assert_eq!(transparent, 0, "all D pixels are opaque");
                assert!(sample.is_fully_opaque);
            }
        }
    }

    let equal_codes = &expectations.source_hash_equality;
    assert_eq!(
        equal_codes,
        &vec!["A".to_string(), "B".to_string(), "C".to_string()]
    );
    assert_eq!(hashes["A"], hashes["B"]);
    assert_eq!(hashes["B"], hashes["C"]);
    assert_ne!(hashes["A"], hashes["D"]);
}

#[test]
fn frame_rectangles_and_pixel_digests_are_independent() {
    let expectations = load_expectations();
    let atlas = atlas_rgba();
    let sample_a = expectation_for(&expectations, "A");
    assert_eq!(sample_a.frames.len(), 8);
    assert_eq!(sample_a.slot_count, 8);
    assert_eq!(sample_a.empty_keys, vec!["f07".to_string()]);
    assert_eq!(
        sample_a.frame_size,
        Size {
            width: 64,
            height: 64
        }
    );

    // Recompute coordinates from the documented 4x2 row-major rule instead
    // of calling the sample generator.
    for (slot, frame) in sample_a.frames.iter().enumerate() {
        let column = slot as u32 % 4;
        let row = slot as u32 / 4;
        let expected_rect = Rect {
            x: column * 64,
            y: row * 64,
            width: 64,
            height: 64,
        };
        assert_eq!(frame.rect, expected_rect, "slot {slot} rect");
        assert_eq!(frame.key, format!("f{slot:02}"));
        assert_eq!(frame.empty, frame.key == "f07");
        let pixels = crop_rgba(&atlas, ATLAS_WIDTH, frame.rect);
        assert_eq!(
            sha256_hex(&pixels),
            frame.pixel_sha256,
            "slot {}",
            frame.key
        );
        if frame.empty {
            assert!(pixels.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 0));
        } else {
            assert!(
                pixels
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|pixel| pixel[3] == 255)
            );
            assert!(pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[3] == 0));
        }
    }
    assert_eq!(
        sample_a.frames[4].rect,
        Rect {
            x: 0,
            y: 64,
            width: 64,
            height: 64
        }
    );
    assert_eq!(
        sample_a.frames[7].rect,
        Rect {
            x: 192,
            y: 64,
            width: 64,
            height: 64
        }
    );
    assert_eq!(
        expectations.checked_frames["f04"],
        Rect {
            x: 0,
            y: 64,
            width: 64,
            height: 64
        }
    );
    assert_eq!(
        expectations.checked_frames["f07"],
        Rect {
            x: 192,
            y: 64,
            width: 64,
            height: 64
        }
    );

    let mut unique_hashes = std::collections::BTreeSet::new();
    for frame in sample_a.frames.iter().filter(|frame| !frame.empty) {
        assert!(
            unique_hashes.insert(frame.pixel_sha256.clone()),
            "non-empty slots must have distinct pixels: {}",
            frame.key
        );
    }

    let sample_d = expectation_for(&expectations, "D");
    assert_eq!(sample_d.frames.len(), 1);
    assert_eq!(sample_d.slot_count, 1);
    assert_eq!(sample_d.frames[0].key, "f00");
    assert_eq!(
        sample_d.frames[0].rect,
        Rect {
            x: 0,
            y: 0,
            width: 64,
            height: 64
        }
    );
    assert!(!sample_d.frames[0].empty);
    let static_pixels = source_rgba(SampleCode::D);
    assert_eq!(sha256_hex(&static_pixels), sample_d.frames[0].pixel_sha256);
    assert!(
        static_pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel[3] == 255)
    );
}

#[test]
fn sample_manifest_and_written_tree_match_expectations() {
    let expectations = load_expectations();
    let manifest = sample_manifest();
    assert_eq!(manifest.items.len(), 4);
    for (item, sample) in manifest.items.iter().zip(&expectations.samples) {
        let code = parse_code(&sample.code);
        assert_eq!(item.source, sample.relative_path);
        let metadata = item.metadata.as_ref().expect("manifest metadata");
        assert_eq!(metadata.title.as_deref(), Some(SAMPLE_TITLE));
        assert!(metadata.tags.contains(&"向上爆发".to_string()));
        let structure = item.frame_structure.as_ref().expect("frame structure");
        assert_eq!(
            format!("{:?}", structure.mode).to_lowercase(),
            sample.frame_structure_mode
        );
        match code {
            SampleCode::A | SampleCode::B | SampleCode::C => {
                assert_eq!(
                    structure.empty_keys.as_ref().unwrap(),
                    &vec![ATLAS_EMPTY_KEY.to_string()]
                );
                let sequence = &structure.sequences.as_ref().unwrap()[0];
                assert_eq!(sequence.name, sample.sequences[0].name);
                assert_eq!(sequence.frames, sample.sequences[0].frames);
                assert_eq!(sequence.fps, Some(sample.sequences[0].fps));
                assert_eq!(sequence.loop_play, sample.sequences[0].loop_play);
                assert_eq!(code == SampleCode::B, sequence.frames.len() == 8);
                assert_eq!(code == SampleCode::C, sequence.loop_play);
            }
            SampleCode::D => {
                assert!(structure.grid.is_none());
                assert!(structure.sequences.is_none());
                assert!(sample.sequences.is_empty());
            }
        }
    }

    let dir = tempfile::tempdir().expect("create temp sample root");
    let written = write_sample_tree(dir.path()).expect("write sample tree");
    assert_eq!(written.len(), 4);
    for entry in &written {
        assert_eq!(entry.path, dir.path().join(&entry.relative_path));
        let bytes = std::fs::read(&entry.path).expect("read written sample");
        assert_eq!(bytes.len(), entry.byte_len);
        assert_eq!(bytes, source_png(entry.code).expect("sample encodes"));
        let sample = expectation_for(&expectations, entry.code.as_str());
        assert_eq!(sha256_hex(&bytes), sample.source_sha256);
        assert!(
            entry.path.file_name().and_then(|name| name.to_str()) == Some(sample.filename.as_str())
        );
    }
    // The temporary tree is removed with the TempDir; nothing is committed.
    assert!(dir.path().join("a/upward_burst.png").exists());
}

#[derive(Debug, Clone, Copy)]
struct CandidateFacts {
    transparent: bool,
    cell_size: Size,
    sequences: [Option<SequenceFacts>; 1],
}

#[derive(Debug, Clone, Copy)]
struct SequenceFacts {
    playback_frame_count: u32,
    fps: f64,
    loop_play: bool,
}

fn candidate_facts(sample: &SampleExpectation) -> CandidateFacts {
    let sequence = sample.sequences.first().map(|sequence| SequenceFacts {
        playback_frame_count: sequence.frames.len() as u32,
        fps: sequence.fps,
        loop_play: sequence.loop_play,
    });
    CandidateFacts {
        transparent: sample.transparent_pixel_count > 0,
        cell_size: sample.frame_size,
        sequences: [sequence],
    }
}

fn failed_conditions(facts: &CandidateFacts, filters: &ScenarioFilters) -> Vec<String> {
    let mut failed = Vec::new();
    if facts.transparent != filters.transparent {
        failed.push("transparent".to_string());
    }
    if facts.cell_size != filters.cell_size {
        failed.push("cell_size".to_string());
    }
    let sequences: Vec<SequenceFacts> = facts.sequences.into_iter().flatten().collect();
    let combined = sequences.iter().any(|sequence| {
        sequence.playback_frame_count == filters.playback_frame_count
            && sequence.fps == filters.fps
            && sequence.loop_play == filters.loop_play
    });
    if !combined {
        let conditions = [
            (
                "playback_frame_count",
                sequences
                    .iter()
                    .any(|sequence| sequence.playback_frame_count == filters.playback_frame_count),
            ),
            (
                "fps",
                sequences.iter().any(|sequence| sequence.fps == filters.fps),
            ),
            (
                "loop",
                sequences
                    .iter()
                    .any(|sequence| sequence.loop_play == filters.loop_play),
            ),
        ];
        let mut any_failed = false;
        for (name, satisfied) in conditions {
            if !satisfied {
                failed.push(name.to_string());
                any_failed = true;
            }
        }
        if !any_failed {
            failed.push("sequence_conjunction".to_string());
        }
    }
    failed
}

#[test]
fn search_conditions_use_unknown_excludes_semantics() {
    let expectations = load_expectations();
    let scenario = &expectations.search_scenario;
    for sample in &expectations.samples {
        let facts = candidate_facts(sample);
        // All four samples match the lexical query through their shared title.
        let metadata = sample_metadata(parse_code(&sample.code));
        assert!(
            metadata
                .title
                .as_deref()
                .is_some_and(|title| title.contains(&scenario.query))
        );
        let failed = failed_conditions(&facts, &scenario.filters);
        let expected = &scenario.expected[&sample.code];
        assert_eq!(
            failed.is_empty(),
            expected.matches,
            "match decision for {}",
            sample.code
        );
        assert_eq!(
            failed, expected.failed_conditions,
            "failed filters for {}",
            sample.code
        );
        assert_eq!(
            sample.judgment,
            if expected.matches {
                "target"
            } else {
                "excluded"
            }
        );
        if expected.matches {
            assert!(sample.exclusion_reason.is_none());
        } else {
            assert!(sample.exclusion_reason.is_some());
        }
    }
    assert!(scenario.expected["A"].matches);
    assert!(!scenario.expected["B"].matches);
    assert!(!scenario.expected["C"].matches);
    assert!(!scenario.expected["D"].matches);

    // Explicit loop=false must not treat unknown sequence facts as matching.
    let static_facts = candidate_facts(expectation_for(&expectations, "D"));
    let only_loop = ScenarioFilters {
        transparent: true,
        cell_size: Size {
            width: 64,
            height: 64,
        },
        playback_frame_count: 1,
        fps: 12.0,
        loop_play: false,
    };
    let failed = failed_conditions(&static_facts, &only_loop);
    assert!(failed.contains(&"loop".to_string()));
}

#[derive(Debug)]
struct Evidence {
    source_sha256: String,
    version_label: String,
    playback_frames: Vec<String>,
    fps: Option<f64>,
    loop_play: Option<bool>,
}

fn validate_source(expected: &SampleExpectation, bytes: &[u8]) -> Result<(), String> {
    let actual = sha256_hex(bytes);
    if actual == expected.source_sha256 {
        Ok(())
    } else {
        Err(format!(
            "source sha256 mismatch: expected {}, got {actual}",
            expected.source_sha256
        ))
    }
}

fn validate_frame_position(
    expected: &SampleExpectation,
    frame_key: &str,
    rect: Rect,
) -> Result<(), String> {
    let frame = expected
        .frames
        .iter()
        .find(|frame| frame.key == frame_key)
        .ok_or_else(|| format!("frame {frame_key} not found in {}", expected.code))?;
    if frame.rect == rect {
        Ok(())
    } else {
        Err(format!(
            "frame {frame_key} rect mismatch: expected {:?}, got {:?}",
            frame.rect, rect
        ))
    }
}

fn validate_evidence(expected: &SampleExpectation, evidence: &Evidence) -> Result<(), String> {
    if evidence.source_sha256 != expected.source_sha256 {
        return Err(format!(
            "source sha256 mismatch: expected {}, got {}",
            expected.source_sha256, evidence.source_sha256
        ));
    }
    if evidence.version_label != expected.code {
        return Err(format!(
            "version mismatch: reference belongs to {}, expected {}",
            evidence.version_label, expected.code
        ));
    }
    match expected.sequences.first() {
        Some(sequence) => {
            if evidence.playback_frames != sequence.frames {
                return Err(format!(
                    "playback list mismatch for version {}: expected {} frames, got {} frames",
                    expected.code,
                    sequence.frames.len(),
                    evidence.playback_frames.len()
                ));
            }
            if evidence.fps != Some(sequence.fps) {
                return Err(format!("fps mismatch for version {}", expected.code));
            }
            if evidence.loop_play != Some(sequence.loop_play) {
                return Err(format!("loop mismatch for version {}", expected.code));
            }
        }
        None => {
            if !evidence.playback_frames.is_empty()
                || evidence.fps.is_some()
                || evidence.loop_play.is_some()
            {
                return Err(format!(
                    "static sample {} must not carry playback facts",
                    expected.code
                ));
            }
        }
    }
    Ok(())
}

#[test]
fn validators_check_search_frame_source_and_mixed_evidence() {
    let expectations = load_expectations();
    let sample_a = expectation_for(&expectations, "A");
    let sample_b = expectation_for(&expectations, "B");
    let sample_d = expectation_for(&expectations, "D");

    let atlas_a = source_png(SampleCode::A).expect("A encodes");
    let atlas_b = source_png(SampleCode::B).expect("B encodes");
    let static_d = source_png(SampleCode::D).expect("D encodes");
    assert_eq!(atlas_a, atlas_b, "A and B share source bytes");
    assert_eq!(
        sha256_hex(&atlas_a),
        sha256_hex(&atlas_b),
        "hash equality is why source hash alone cannot separate A and B"
    );

    // Source validation.
    assert!(validate_source(sample_a, &atlas_a).is_ok());
    assert!(validate_source(sample_d, &static_d).is_ok());
    assert!(validate_source(sample_a, &static_d).is_err());
    assert!(validate_source(sample_d, &atlas_a).is_err());

    // Frame position validation.
    assert!(
        validate_frame_position(
            sample_a,
            "f04",
            Rect {
                x: 0,
                y: 64,
                width: 64,
                height: 64
            }
        )
        .is_ok()
    );
    assert!(
        validate_frame_position(
            sample_a,
            "f07",
            Rect {
                x: 192,
                y: 64,
                width: 64,
                height: 64
            }
        )
        .is_ok()
    );
    assert!(
        validate_frame_position(
            sample_a,
            "f04",
            Rect {
                x: 64,
                y: 64,
                width: 64,
                height: 64
            }
        )
        .is_err()
    );

    // Correct A evidence passes.
    let evidence_a = Evidence {
        source_sha256: sha256_hex(&atlas_a),
        version_label: "A".to_string(),
        playback_frames: sample_a.sequences[0].frames.clone(),
        fps: Some(sample_a.sequences[0].fps),
        loop_play: Some(sample_a.sequences[0].loop_play),
    };
    assert!(validate_evidence(sample_a, &evidence_a).is_ok());

    // Mixing B's reference/playback info with A's original image (same bytes
    // and same source hash) must fail because the version and playback list
    // do not match A.
    let mixed = Evidence {
        source_sha256: sha256_hex(&atlas_a),
        version_label: "B".to_string(),
        playback_frames: sample_b.sequences[0].frames.clone(),
        fps: Some(sample_b.sequences[0].fps),
        loop_play: Some(sample_b.sequences[0].loop_play),
    };
    assert_eq!(mixed.source_sha256, sample_a.source_sha256);
    let error = validate_evidence(sample_a, &mixed).expect_err("mixed evidence must be rejected");
    assert!(error.contains("version mismatch") || error.contains("playback list mismatch"));

    // Even with A's version label, B's 8-frame list (including empty f07)
    // fails A's 7-frame playback expectation.
    let wrong_playback = Evidence {
        version_label: "A".to_string(),
        playback_frames: sample_b.sequences[0].frames.clone(),
        ..mixed
    };
    let error =
        validate_evidence(sample_a, &wrong_playback).expect_err("playback list must be checked");
    assert!(error.contains("playback list mismatch"));

    // A single static image does not accept playback facts.
    let static_with_playback = Evidence {
        source_sha256: sha256_hex(&static_d),
        version_label: "D".to_string(),
        playback_frames: vec!["f00".to_string()],
        fps: Some(12.0),
        loop_play: Some(false),
    };
    assert!(validate_evidence(sample_d, &static_with_playback).is_err());
}
