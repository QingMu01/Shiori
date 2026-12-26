use super::corpus::*;
use super::support::*;
use super::*;

pub(crate) fn assert_fixture_matches_corpus(fixture: &Value, specs: &[CorpusAsset], root: &Path) {
    let fixture_assets = fixture["assets"].as_array().expect("fixture assets");
    // The frozen fixture must describe exactly the corpus used by the test:
    // key set, metadata and frame/structure properties are cross-checked so
    // fixture drift cannot silently change evaluation meaning.
    let spec_by_key: HashMap<&str, &CorpusAsset> =
        specs.iter().map(|spec| (spec.key, spec)).collect();
    let fixture_keys: std::collections::HashSet<&str> = fixture_assets
        .iter()
        .map(|asset| asset["key"].as_str().expect("fixture asset key"))
        .collect();
    let spec_keys: std::collections::HashSet<&str> = specs.iter().map(|spec| spec.key).collect();
    assert_eq!(fixture_keys, spec_keys, "fixture asset key set drifted");
    let mut fixture_by_key: HashMap<&str, &Value> = HashMap::new();
    for asset in fixture_assets {
        let key = asset["key"].as_str().expect("fixture asset key");
        fixture_by_key.insert(key, asset);
        let spec = spec_by_key[key];
        let expected_group = if key.starts_with("n_") {
            "neutral"
        } else {
            "named"
        };
        assert_eq!(asset["group"], json!(expected_group), "group for {key}");
        assert_eq!(
            asset["summary"].as_str(),
            Some(spec.summary),
            "fixture summary drifted for {key}"
        );
        assert_eq!(
            asset["relative_path"].as_str(),
            Some(spec.relative_path.as_str()),
            "fixture relative_path drifted for {key}"
        );
        let fixture_metadata: MetadataFields =
            serde_json::from_value(asset["metadata"].clone()).expect("fixture metadata");
        assert_eq!(
            fixture_metadata, spec.metadata,
            "fixture metadata drifted for {key}"
        );
        let structure = &asset["structure"];
        assert_eq!(
            structure["mode"],
            serde_json::to_value(spec.frame_structure.mode).unwrap(),
            "structure mode for {key}"
        );
        let expected = spec
            .frame_structure
            .sequences
            .as_ref()
            .and_then(|sequences| sequences.first());
        match expected {
            Some(sequence) => {
                assert_eq!(
                    structure["playback_frame_count"],
                    json!(sequence.frames.len()),
                    "frame count for {key}"
                );
                assert_eq!(structure["fps"], json!(sequence.fps), "fps for {key}");
                assert_eq!(
                    structure["loop"],
                    json!(sequence.loop_play),
                    "loop for {key}"
                );
            }
            None => {
                assert_eq!(
                    structure["playback_frame_count"],
                    Value::Null,
                    "single structure for {key}"
                );
                assert_eq!(structure["fps"], Value::Null, "single fps for {key}");
                assert_eq!(structure["loop"], Value::Null, "single loop for {key}");
            }
        }

        // Frozen raw-material digest: compare against the generated source
        // file and the normalized FrameMap so neither generator nor fixture
        // can drift silently.
        let source_bytes = fs::read(root.join(&spec.relative_path))
            .unwrap_or_else(|error| panic!("read corpus source {}: {error}", spec.relative_path));
        assert_eq!(
            asset["source_sha256"].as_str(),
            Some(eval_sha256_hex(&source_bytes).as_str()),
            "source sha256 drifted for {key}"
        );
        assert_eq!(
            asset["source_size_bytes"].as_u64(),
            Some(source_bytes.len() as u64),
            "source size drifted for {key}"
        );
        let (width, height, rgba) = decode_eval_png_rgba(&source_bytes);
        assert_eq!(
            asset["source_width"],
            json!(width),
            "source width for {key}"
        );
        assert_eq!(
            asset["source_height"],
            json!(height),
            "source height for {key}"
        );
        assert_eq!(
            asset["pixel_sha256"].as_str(),
            Some(eval_sha256_hex(&rgba).as_str()),
            "whole-image pixel sha256 drifted for {key}"
        );
        let normalized = shiori_core::assets::frames::normalize_frame_structure(
            &spec.frame_structure,
            width,
            height,
        )
        .unwrap_or_else(|error| panic!("normalize fixture structure for {key}: {error:?}"));
        let fixture_frames = asset["frames"].as_array().expect("fixture frames");
        assert_eq!(
            fixture_frames.len(),
            normalized.frame_map.frames.len(),
            "frame count drifted for {key}"
        );
        for (fixture_frame, expected_frame) in fixture_frames
            .iter()
            .zip(normalized.frame_map.frames.iter())
        {
            assert_eq!(fixture_frame["key"], json!(expected_frame.key));
            assert_eq!(
                fixture_frame["rect"],
                serde_json::to_value(expected_frame.rect).unwrap(),
                "frame rect drifted for {key}/{}",
                expected_frame.key
            );
            assert_eq!(fixture_frame["empty"], json!(expected_frame.empty));
            let pixels = crop_eval_rgba(&rgba, width, expected_frame.rect);
            assert_eq!(
                fixture_frame["pixel_sha256"].as_str(),
                Some(eval_sha256_hex(&pixels).as_str()),
                "frame pixel sha256 drifted for {key}/{}",
                expected_frame.key
            );
        }
    }
}

pub(crate) fn assert_imported_assets_match_fixture(
    admin: &mut ApiClient,
    specs: &[CorpusAsset],
    assets: &HashMap<String, ImportedAsset>,
    fixture: &Value,
) {
    let fixture_assets = fixture["assets"].as_array().expect("fixture assets");
    let mut fixture_by_key: HashMap<&str, &Value> = HashMap::new();
    for asset in fixture_assets {
        fixture_by_key.insert(asset["key"].as_str().expect("fixture asset key"), asset);
    }
    // Cross-check the frozen digests and FrameMap against the committed
    // authoritative version, not only the pre-import source tree.
    for spec in specs {
        let fixture = fixture_by_key[spec.key];
        let imported = &assets[spec.key];
        let asset_view = admin
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: imported.asset_id.clone(),
                    version_id: Some(imported.version_id.clone()),
                }],
                include_suggestions: None,
            })
            .expect("assets.get for fixture drift check")
            .items
            .into_iter()
            .next()
            .and_then(|item| item.asset)
            .unwrap_or_else(|| panic!("missing imported asset {}", spec.key));
        let fixture_metadata: MetadataFields =
            serde_json::from_value(fixture["metadata"].clone()).unwrap();
        assert_eq!(
            asset_view.metadata.fields, fixture_metadata,
            "imported metadata drifted for {}",
            spec.key
        );
        let version = &asset_view.version;
        let file_ref = &version.file_refs[0];
        assert_eq!(
            file_ref.blob_sha256,
            fixture["source_sha256"].as_str().unwrap(),
            "imported blob sha drifted for {}",
            spec.key
        );
        assert_eq!(
            file_ref.size_bytes,
            fixture["source_size_bytes"].as_u64().unwrap(),
            "imported blob size drifted for {}",
            spec.key
        );
        assert_eq!(
            version.technical_facts.sha256,
            fixture["source_sha256"].as_str().unwrap(),
            "technical facts sha drifted for {}",
            spec.key
        );
        assert_eq!(
            version.technical_facts.source_width,
            fixture["source_width"].as_u64().unwrap() as u32,
            "technical facts width drifted for {}",
            spec.key
        );
        assert_eq!(
            version.technical_facts.source_height,
            fixture["source_height"].as_u64().unwrap() as u32,
            "technical facts height drifted for {}",
            spec.key
        );
        let fixture_frames = fixture["frames"].as_array().unwrap();
        assert_eq!(
            version.frame_map.frames.len(),
            fixture_frames.len(),
            "imported frame map length drifted for {}",
            spec.key
        );
        for (frame, fixture_frame) in version.frame_map.frames.iter().zip(fixture_frames) {
            assert_eq!(frame.key, fixture_frame["key"].as_str().unwrap());
            assert_eq!(
                serde_json::to_value(frame.rect).unwrap(),
                fixture_frame["rect"],
                "imported frame rect drifted for {}/{}",
                spec.key,
                frame.key
            );
            assert_eq!(
                frame.empty,
                fixture_frame["empty"].as_bool().unwrap(),
                "imported frame empty flag drifted for {}/{}",
                spec.key,
                frame.key
            );
        }
    }
}
