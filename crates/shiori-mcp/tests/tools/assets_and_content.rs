use super::support::*;
use super::*;

#[test]
fn get_assets_get_previews_and_read_content_tools() {
    let mut fixture = Fixture::setup();
    let session = issue_session(&mut fixture.admin, "content-tool", CapabilityTier::ReadOnly);
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();

    let fake_version = "018f4c2a-0000-7000-8000-000000000088";
    assert_get_assets_batch(&mut client, &fixture, fake_version);
    assert_filmstrip_previews(&mut client, &mut fixture);
    assert_slot_overlay_scaling(&mut client, &fixture);
    assert_preview_errors_and_paused_cache(&mut client, &mut fixture, fake_version);
    assert_read_content_original_and_ranged(&mut client, &fixture);
    assert_read_content_chunked_reassembly(&mut client, &fixture);
    assert_read_content_variants_and_validation(&mut client, &fixture);

    drop(client);
    fixture.stop();
}

fn assert_get_assets_batch(client: &mut McpClient, fixture: &Fixture, fake_version: &str) {
    // get_assets batch.
    let response = client.tools_call(
        "get_assets",
        json!({
            "items": [
                { "asset_id": fixture.a.asset_id },
                { "asset_id": fixture.b.asset_id },
                { "asset_id": fixture.c.asset_id },
                { "asset_id": fixture.d.asset_id }
            ]
        }),
    );
    let result = tool_ok(&response);
    let structured = &result["structuredContent"];
    assert_eq!(structured["success_count"], json!(4));
    assert_eq!(structured["failure_count"], json!(0));
    let items = structured["items"].as_array().unwrap();
    let a_asset = &items[0]["asset"];
    assert_eq!(a_asset["asset_id"], json!(fixture.a.asset_id));
    assert_eq!(a_asset["current_version_id"], json!(fixture.a.version_id));
    assert_eq!(a_asset["lifecycle"]["status"], json!("active"));
    assert_eq!(a_asset["metadata"]["fields"]["title"], json!("向上爆发"));
    assert_eq!(
        a_asset["version"]["frame_structure_summary"]["slot_count"],
        json!(8)
    );
    assert_eq!(
        a_asset["version"]["frame_structure_summary"]["empty_slot_count"],
        json!(1)
    );
    assert_eq!(
        a_asset["version"]["frame_structure_summary"]["playback_frame_count"],
        json!(7)
    );
    assert_eq!(
        a_asset["version"]["frame_structure_summary"]["fps"],
        json!(12.0)
    );
    assert_eq!(
        a_asset["version"]["frame_structure_summary"]["loop"],
        json!(false)
    );
    assert_eq!(
        a_asset["version"]["frame_structure_summary"]["default_sequence"],
        json!("default")
    );
    let b_asset = &items[1]["asset"];
    assert_eq!(
        b_asset["version"]["frame_structure_summary"]["playback_frame_count"],
        json!(8)
    );
    let c_asset = &items[2]["asset"];
    assert_eq!(
        c_asset["version"]["frame_structure_summary"]["loop"],
        json!(true)
    );
    let d_asset = &items[3]["asset"];
    assert_eq!(d_asset["asset_class"], json!("static_image"));
    assert_eq!(
        d_asset["version"]["frame_structure_summary"]["mode"],
        json!("single")
    );
    assert!(
        d_asset["version"]["frame_structure_summary"]
            .get("playback_frame_count")
            .is_none()
    );
    assert_eq!(result["content"].as_array().unwrap().len(), 1);
    let assets_text = result["content"][0]["text"].as_str().unwrap();
    for asset in [&fixture.a, &fixture.b, &fixture.c, &fixture.d] {
        assert!(assets_text.contains(&asset.asset_id));
    }
    assert!(assets_text.contains("slot_count=8"));
    assert!(assets_text.contains("playback_frame_count=7"));
    assert!(assets_text.contains("default_sequence=default"));

    // Old/unknown version and unknown asset return identical generic not_found.
    let unknown_asset = "018f4c2a-0000-7000-8000-000000000099";
    let wrong_version = client.tools_call(
        "get_assets",
        json!({ "items": [{ "asset_id": fixture.a.asset_id, "version_id": fake_version }] }),
    );
    let wrong_version_result = tool_ok(&wrong_version);
    let wrong_item = &wrong_version_result["structuredContent"]["items"][0];
    assert_eq!(wrong_item["ok"], json!(false));
    assert_eq!(wrong_item["error"]["code"], json!("not_found"));
    assert_eq!(wrong_item["error"]["message"], json!("resource not found"));
    assert_eq!(wrong_item["error"]["details"], json!({}));
    let unknown_result = client.tools_call(
        "get_assets",
        json!({ "items": [{ "asset_id": unknown_asset }] }),
    );
    let unknown_result = tool_ok(&unknown_result);
    assert_eq!(
        unknown_result["structuredContent"]["items"][0]["error"],
        wrong_item["error"]
    );
}

fn assert_filmstrip_previews(client: &mut McpClient, fixture: &mut Fixture) {
    // get_previews A filmstrip: 7 ordered frames, f04 locatable, PNG + link.
    let response = client.tools_call(
        "get_previews",
        json!({ "asset_id": fixture.a.asset_id, "kind": "filmstrip" }),
    );
    let result = tool_ok(&response);
    let structured = &result["structuredContent"];
    let preview = &structured["preview"];
    assert_eq!(structured["mime"], json!("image/png"));
    assert_eq!(preview["kind"], json!("filmstrip"));
    assert_eq!(preview["asset_id"], json!(fixture.a.asset_id));
    assert_eq!(preview["version_id"], json!(fixture.a.version_id));
    assert_eq!(preview["sequence"], json!("default"));
    let frames = preview["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 7);
    for (index, frame) in frames.iter().enumerate() {
        assert_eq!(frame["label"], json!(index + 1));
        assert_eq!(frame["index"], json!(index));
        assert_eq!(frame["frame_key"], json!(format!("f{index:02}")));
    }
    assert_eq!(frames[4]["frame_key"], json!("f04"));
    assert_eq!(
        frames[4]["source_rect"],
        json!({ "x": 0, "y": 64, "width": 64, "height": 64 })
    );
    let fidx = preview["preview_id"].as_str().unwrap();
    let content = result["content"].as_array().unwrap();
    assert_eq!(content.len(), 3);
    assert_eq!(content[0]["type"], json!("text"));
    let manifest_text = content[0]["text"].as_str().unwrap();
    assert!(manifest_text.contains(fidx));
    assert!(manifest_text.contains("label=5 index=4 frame_key=f04"));
    assert_eq!(content[1]["type"], json!("image"));
    assert_eq!(content[1]["mimeType"], json!("image/png"));
    assert_eq!(
        &png_bytes(content[1]["data"].as_str().unwrap())[..4],
        b"\x89PNG"
    );
    assert_eq!(content[2]["type"], json!("resource_link"));
    assert_eq!(content[2]["uri"], json!(format!("shiori://preview/{fidx}")));
    assert_eq!(struct_image_sha(structured, content), json!(true));
    let _ = preview_id_read_succeeds(&mut fixture.admin, fidx);

    // B filmstrip includes trailing empty f07; slot_overlay has all 8 slots.
    let b_response = client.tools_call(
        "get_previews",
        json!({ "asset_id": fixture.b.asset_id, "kind": "filmstrip" }),
    );
    let b_result = tool_ok(&b_response);
    let b_frames = b_result["structuredContent"]["preview"]["frames"]
        .as_array()
        .unwrap();
    assert_eq!(b_frames.len(), 8);
    assert_eq!(b_frames[7]["frame_key"], json!("f07"));
    assert_eq!(b_frames[7]["empty"], json!(true));
    assert_eq!(b_frames[7]["label"], json!(8));
}

fn assert_slot_overlay_scaling(client: &mut McpClient, fixture: &Fixture) {
    let overlay = client.tools_call(
        "get_previews",
        json!({ "asset_id": fixture.a.asset_id, "kind": "slot_overlay", "background": "dark" }),
    );
    let overlay_result = tool_ok(&overlay);
    let overlay_preview = &overlay_result["structuredContent"]["preview"];
    assert_eq!(overlay_preview["kind"], json!("slot_overlay"));
    assert_eq!(overlay_preview["background"], json!("dark"));
    assert_eq!(overlay_preview["frames"].as_array().unwrap().len(), 8);
    assert_eq!(overlay_preview["frames"][7]["empty"], json!(true));
    assert_eq!(overlay_preview["frames"][0]["label"], json!(1));
    let scaled_overlay = client.tools_call(
        "get_previews",
        json!({
            "asset_id": fixture.a.asset_id,
            "kind": "slot_overlay",
            "background": "dark",
            "max_size": 64
        }),
    );
    let scaled_overlay_result = tool_ok(&scaled_overlay);
    let scaled_overlay_preview = &scaled_overlay_result["structuredContent"]["preview"];
    assert_eq!(
        scaled_overlay_preview["preview_id"],
        overlay_preview["preview_id"]
    );
    assert_eq!(scaled_overlay_preview["width"], overlay_preview["width"]);
    assert_eq!(scaled_overlay_preview["height"], overlay_preview["height"]);
    let scaled_overlay_bytes = png_bytes(
        scaled_overlay_result["content"]
            .as_array()
            .unwrap()
            .iter()
            .find(|block| block["type"] == json!("image"))
            .expect("scaled image block")["data"]
            .as_str()
            .unwrap(),
    );
    let overlay_bytes = png_bytes(
        overlay_result["content"]
            .as_array()
            .unwrap()
            .iter()
            .find(|block| block["type"] == json!("image"))
            .expect("overlay image block")["data"]
            .as_str()
            .unwrap(),
    );
    assert!(scaled_overlay_bytes.len() < overlay_bytes.len());
    assert_eq!(
        scaled_overlay_result["structuredContent"]["byte_length"],
        json!(scaled_overlay_bytes.len() as u64)
    );
    assert_eq!(
        scaled_overlay_result["structuredContent"]["image_sha256"],
        json!(common::sha256_hex(&scaled_overlay_bytes))
    );
}

fn assert_preview_errors_and_paused_cache(
    client: &mut McpClient,
    fixture: &mut Fixture,
    fake_version: &str,
) {
    // Preview errors: invalid combo, missing frame key, missing sequence/version.
    let frame_without_key = client.tools_call(
        "get_previews",
        json!({ "asset_id": fixture.a.asset_id, "kind": "frame" }),
    );
    let error = assert_tool_error(&frame_without_key, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("frame_key"));
    let missing_sequence = client.tools_call(
        "get_previews",
        json!({ "asset_id": fixture.a.asset_id, "kind": "filmstrip", "sequence": "missing" }),
    );
    let error = assert_tool_error(&missing_sequence, ErrorCode::NotFound);
    assert_eq!(error["message"], json!("resource not found"));
    assert_eq!(error["details"], json!({}));
    let wrong_version = client.tools_call(
        "get_previews",
        json!({ "asset_id": fixture.a.asset_id, "version_id": fake_version, "kind": "filmstrip" }),
    );
    let error = assert_tool_error(&wrong_version, ErrorCode::NotFound);
    assert_eq!(error["message"], json!("resource not found"));
    assert_eq!(error["details"], json!({}));

    // Paused derived preview cache miss maps to conflict.
    fixture
        .admin
        .admin_maintenance_pause_derived(None)
        .expect("pause");
    let paused_preview = client.tools_call(
        "get_previews",
        json!({
            "asset_id": fixture.a.asset_id,
            "kind": "filmstrip",
            "background": "light"
        }),
    );
    let error = assert_tool_error(&paused_preview, ErrorCode::Conflict);
    assert_eq!(error["details"]["reason"], json!("derived_paused"));
    fixture
        .admin
        .admin_maintenance_resume_derived(None)
        .expect("resume");
}

fn assert_read_content_original_and_ranged(client: &mut McpClient, fixture: &Fixture) {
    // read_content original bytes.
    let response = client.tools_call("read_content", json!({ "asset_id": fixture.a.asset_id }));
    let result = tool_ok(&response);
    let structured = &result["structuredContent"];
    assert_eq!(structured["asset_id"], json!(fixture.a.asset_id));
    assert_eq!(structured["version_id"], json!(fixture.a.version_id));
    assert_eq!(structured["file_role"], json!("primary"));
    assert_eq!(structured["name"], json!("upward_burst.png"));
    assert_eq!(structured["mime"], json!("image/png"));
    assert_eq!(structured["sha256"], json!(fixture.samples.atlas_sha256));
    assert_eq!(structured["total_size"], json!(fixture.samples.atlas_len));
    assert_eq!(structured["offset"], json!(0));
    assert_eq!(
        structured["bytes_returned"],
        json!(fixture.samples.atlas_len)
    );
    assert_eq!(structured["truncated"], json!(false));
    assert_eq!(structured["encoding"], json!("base64"));
    let content_uri = format!(
        "shiori://content/{}/{}/primary",
        fixture.a.asset_id, fixture.a.version_id
    );
    assert_eq!(structured["resource_uri"], json!(content_uri));
    assert!(structured.get("data_base64").is_none());
    let content = result["content"].as_array().unwrap();
    assert!(content.len() >= 3);
    assert_eq!(content[0]["type"], json!("text"));
    let content_text = content[0]["text"].as_str().unwrap();
    assert!(content_text.contains(&fixture.samples.atlas_sha256));
    assert!(content_text.contains("truncated=false"));
    let image = content
        .iter()
        .find(|block| block["type"] == json!("image"))
        .expect("image block");
    let bytes = png_bytes(image["data"].as_str().unwrap());
    let sample_bytes = fs::read(fixture.samples.root.join("a/upward_burst.png")).unwrap();
    assert_eq!(bytes, sample_bytes);
    let link = content
        .iter()
        .find(|block| block["type"] == json!("resource_link"))
        .expect("resource link");
    assert_eq!(link["uri"], json!(content_uri));
    assert_eq!(link["name"], json!("upward_burst.png"));
    assert_eq!(link["mimeType"], json!("image/png"));

    // Ranged read is explicitly truncated and returns the range bytes in
    // structuredContent.data_base64 instead of inlining them.
    let sample_bytes = fs::read(fixture.samples.root.join("a/upward_burst.png")).unwrap();
    let ranged = client.tools_call(
        "read_content",
        json!({ "asset_id": fixture.a.asset_id, "offset": 10, "max_bytes": 20 }),
    );
    let ranged_result = tool_ok(&ranged);
    let ranged_structured = &ranged_result["structuredContent"];
    assert_eq!(ranged_structured["offset"], json!(10));
    assert_eq!(ranged_structured["bytes_returned"], json!(20));
    assert_eq!(ranged_structured["truncated"], json!(true));
    assert_eq!(
        png_bytes(ranged_structured["data_base64"].as_str().unwrap()),
        sample_bytes[10..30]
    );
    let ranged_content = ranged_result["content"].as_array().unwrap();
    assert!(
        ranged_content
            .iter()
            .all(|block| block["type"] != json!("image"))
    );
    let ranged_summary = ranged_content[0]["text"].as_str().unwrap();
    assert!(ranged_summary.contains("truncated=true"));
    assert!(ranged_summary.contains("structuredContent.data_base64"));
    assert!(!ranged_summary.contains("omitted"));
    assert!(
        ranged_content
            .iter()
            .any(|block| block["type"] == json!("resource_link"))
    );
}

fn assert_read_content_chunked_reassembly(client: &mut McpClient, fixture: &Fixture) {
    let sample_bytes = fs::read(fixture.samples.root.join("a/upward_burst.png")).unwrap();
    // Reading every chunk by offset reconstructs the full file hash; even the
    // final chunk (truncated=false, offset>0) must not become an image block.
    let chunk_size: u64 = 137;
    let total_len = sample_bytes.len() as u64;
    let mut offset = 0u64;
    let mut assembled = Vec::new();
    let mut block_count = 0usize;
    while offset < total_len {
        let chunk = client.tools_call(
            "read_content",
            json!({
                "asset_id": fixture.a.asset_id,
                "offset": offset,
                "max_bytes": chunk_size
            }),
        );
        let chunk_result = tool_ok(&chunk);
        let chunk_structured = &chunk_result["structuredContent"];
        let expected_len = (total_len - offset).min(chunk_size);
        let is_last = offset + expected_len == total_len;
        assert_eq!(chunk_structured["offset"], json!(offset));
        assert_eq!(chunk_structured["bytes_returned"], json!(expected_len));
        assert_eq!(chunk_structured["truncated"], json!(!is_last));
        let block_bytes = png_bytes(
            chunk_structured["data_base64"]
                .as_str()
                .expect("range bytes"),
        );
        assert_eq!(block_bytes.len() as u64, expected_len);
        assert_eq!(
            block_bytes,
            sample_bytes[offset as usize..(offset + expected_len) as usize]
        );
        let chunk_content = chunk_result["content"].as_array().unwrap();
        assert!(
            chunk_content
                .iter()
                .all(|block| block["type"] != json!("image"))
        );
        let chunk_summary = chunk_content[0]["text"].as_str().unwrap();
        assert!(chunk_summary.contains(&format!("offset={offset}")));
        assert!(chunk_summary.contains(&format!("bytes_returned={expected_len}")));
        assert!(chunk_summary.contains("structuredContent.data_base64"));
        assert!(!chunk_summary.contains("omitted"));
        if is_last {
            assert!(offset > 0, "final chunk is a partial range");
            assert!(chunk_summary.contains("not the complete file"));
        }
        assembled.extend_from_slice(&block_bytes);
        offset += expected_len;
        block_count += 1;
    }
    assert!(block_count > 1, "fixture should span multiple chunks");
    assert_eq!(assembled, sample_bytes);
    assert_eq!(common::sha256_hex(&assembled), fixture.samples.atlas_sha256);
}

fn assert_read_content_variants_and_validation(client: &mut McpClient, fixture: &Fixture) {
    // read_content D has distinct bytes; offset past EOF and schema errors.
    let d_read = client.tools_call("read_content", json!({ "asset_id": fixture.d.asset_id }));
    let d_result = tool_ok(&d_read);
    assert_eq!(
        d_result["structuredContent"]["sha256"],
        json!(fixture.samples.d_sha256)
    );
    assert_eq!(
        d_result["structuredContent"]["total_size"],
        json!(fixture.samples.d_len)
    );
    let past_eof = client.tools_call(
        "read_content",
        json!({ "asset_id": fixture.a.asset_id, "offset": fixture.samples.atlas_len + 10 }),
    );
    let error = assert_tool_error(&past_eof, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("offset"));

    // Schema validation happens before Core.
    let bad_extra = client.tools_call(
        "read_content",
        json!({ "asset_id": fixture.a.asset_id, "bogus": 1 }),
    );
    let error = assert_tool_error(&bad_extra, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("bogus"));
    let bad_max = client.tools_call(
        "read_content",
        json!({ "asset_id": fixture.a.asset_id, "max_bytes": 0 }),
    );
    let error = assert_tool_error(&bad_max, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("max_bytes"));
    let bad_role = client.tools_call(
        "read_content",
        json!({ "asset_id": fixture.a.asset_id, "file_role": "nope" }),
    );
    let error = assert_tool_error(&bad_role, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("file_role"));
    let bad_columns = client.tools_call(
        "get_previews",
        json!({ "asset_id": fixture.a.asset_id, "kind": "filmstrip", "columns": "2" }),
    );
    let error = assert_tool_error(&bad_columns, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("columns"));
}

#[test]
fn read_content_ordinal_and_content_resource_uri_variants() {
    let mut fixture = Fixture::setup();
    let frames = ["p0", "p1", "p2"]
        .iter()
        .enumerate()
        .map(|(index, key)| {
            let (role, ordinal) = match index {
                0 => (FileRole::Primary, None),
                1 => (FileRole::Attachment, None),
                _ => (FileRole::Attachment, Some(1u32)),
            };
            FrameSpec {
                key: (*key).to_string(),
                source_file: Some(role),
                source_file_ordinal: ordinal,
                rect: None,
                rotated: None,
                trim: None,
                source_size: None,
                pivot: None,
                empty: None,
            }
        })
        .collect();
    let item = ImportManifestItem {
        source: "a/upward_burst.png".to_string(),
        files: Some(vec![
            FileSpec {
                role: FileRole::Attachment,
                source: "d/upward_burst.png".to_string(),
                name: Some("d.png".to_string()),
            },
            FileSpec {
                role: FileRole::Attachment,
                source: "b/upward_burst.png".to_string(),
                name: Some("b.png".to_string()),
            },
        ]),
        metadata: Some(MetadataFields {
            title: Some("多文件序".to_string()),
            ..MetadataFields::default()
        }),
        frame_structure: Some(FrameStructureSpec {
            mode: FrameStructureMode::Files,
            grid: None,
            empty_keys: None,
            frames: Some(frames),
            sequences: Some(vec![SequenceSpec {
                name: "default".to_string(),
                frames: vec!["p0".to_string(), "p1".to_string(), "p2".to_string()],
                fps: Some(12.0),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            }]),
        }),
        placement: None,
    };
    let (_job, items) = commit_manifest(
        &mut fixture.admin,
        &fixture.root_id,
        ImportManifest { items: vec![item] },
    );
    let asset_id = items[0].asset_id.clone().expect("asset id");
    let version_id = items[0].version_id.clone().expect("version id");

    let session = issue_session(&mut fixture.admin, "ordinal-ro", CapabilityTier::ReadOnly);
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();

    let d_bytes = fs::read(fixture.samples.root.join("d/upward_burst.png")).unwrap();
    let b_bytes = fs::read(fixture.samples.root.join("b/upward_burst.png")).unwrap();

    // Tool: attachment ordinal 1 uses a 4th URI segment.
    let response = client.tools_call(
        "read_content",
        json!({
            "asset_id": asset_id,
            "version_id": version_id,
            "file_role": "attachment",
            "ordinal": 1
        }),
    );
    let result = tool_ok(&response);
    let structured = &result["structuredContent"];
    assert_eq!(structured["file_role"], json!("attachment"));
    assert_eq!(structured["ordinal"], json!(1));
    assert_eq!(structured["name"], json!("b.png"));
    assert_eq!(structured["sha256"], json!(fixture.samples.atlas_sha256));
    let uri_ordinal_one = format!("shiori://content/{asset_id}/{version_id}/attachment/1");
    assert_eq!(structured["resource_uri"], json!(uri_ordinal_one));
    let content = result["content"].as_array().unwrap();
    assert!(
        content
            .iter()
            .any(|block| block["type"] == json!("resource_link")
                && block["uri"] == json!(uri_ordinal_one))
    );
    let image = content
        .iter()
        .find(|block| block["type"] == json!("image"))
        .expect("image block");
    assert_eq!(png_bytes(image["data"].as_str().unwrap()), b_bytes);

    // Tool: attachment ordinal 0 (explicit) keeps the 3-segment URI.
    let response = client.tools_call(
        "read_content",
        json!({
            "asset_id": asset_id,
            "version_id": version_id,
            "file_role": "attachment",
            "ordinal": 0
        }),
    );
    let result = tool_ok(&response);
    let structured = &result["structuredContent"];
    assert_eq!(structured["ordinal"], json!(0));
    assert_eq!(structured["name"], json!("d.png"));
    assert_eq!(structured["sha256"], json!(fixture.samples.d_sha256));
    let uri_attachment = format!("shiori://content/{asset_id}/{version_id}/attachment");
    assert_eq!(structured["resource_uri"], json!(uri_attachment));
    let image = result["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|block| block["type"] == json!("image"))
        .expect("image block");
    assert_eq!(png_bytes(image["data"].as_str().unwrap()), d_bytes);

    // Tool: default primary read keeps the existing 3-segment URI.
    let response = client.tools_call(
        "read_content",
        json!({ "asset_id": asset_id, "version_id": version_id }),
    );
    let result = tool_ok(&response);
    let structured = &result["structuredContent"];
    assert_eq!(structured["file_role"], json!("primary"));
    assert_eq!(structured["ordinal"], json!(0));
    let uri_primary = format!("shiori://content/{asset_id}/{version_id}/primary");
    assert_eq!(structured["resource_uri"], json!(uri_primary));

    // Resource URI: 3 segments default ordinal 0, 4 segments select ordinal.
    let read = client.resources_read(&uri_attachment);
    assert!(read["error"].is_null(), "3-segment read failed: {read}");
    let entry = &read["result"]["contents"][0];
    assert_eq!(entry["uri"], json!(uri_attachment));
    assert_eq!(png_bytes(entry["blob"].as_str().unwrap()), d_bytes);
    assert_eq!(entry["_meta"]["shiori"]["file_role"], json!("attachment"));
    assert_eq!(entry["_meta"]["shiori"]["ordinal"], json!(0));
    assert_eq!(
        entry["_meta"]["shiori"]["sha256"],
        json!(fixture.samples.d_sha256)
    );

    let read = client.resources_read(&uri_ordinal_one);
    assert!(read["error"].is_null(), "4-segment read failed: {read}");
    let entry = &read["result"]["contents"][0];
    assert_eq!(entry["uri"], json!(uri_ordinal_one));
    assert_eq!(png_bytes(entry["blob"].as_str().unwrap()), b_bytes);
    assert_eq!(entry["_meta"]["shiori"]["file_role"], json!("attachment"));
    assert_eq!(entry["_meta"]["shiori"]["ordinal"], json!(1));

    let uri_attachment_zero = format!("shiori://content/{asset_id}/{version_id}/attachment/0");
    let read = client.resources_read(&uri_attachment_zero);
    assert!(read["error"].is_null(), "explicit ordinal 0 failed: {read}");
    let entry = &read["result"]["contents"][0];
    assert_eq!(entry["uri"], json!(uri_attachment_zero));
    assert_eq!(png_bytes(entry["blob"].as_str().unwrap()), d_bytes);

    let uri_primary_zero = format!("shiori://content/{asset_id}/{version_id}/primary/0");
    let read = client.resources_read(&uri_primary_zero);
    assert!(read["error"].is_null(), "primary/0 failed: {read}");
    let entry = &read["result"]["contents"][0];
    assert_eq!(entry["uri"], json!(uri_primary_zero));
    assert_eq!(
        png_bytes(entry["blob"].as_str().unwrap()),
        fs::read(fixture.samples.root.join("a/upward_burst.png")).unwrap()
    );

    // Missing ordinal is generic not_found at both tool and resource levels.
    let missing = client.tools_call(
        "read_content",
        json!({
            "asset_id": asset_id,
            "version_id": version_id,
            "file_role": "attachment",
            "ordinal": 9
        }),
    );
    let error = assert_tool_error(&missing, ErrorCode::NotFound);
    assert_eq!(error["details"], json!({}));
    let missing_uri = format!("shiori://content/{asset_id}/{version_id}/attachment/9");
    let response = client.resources_read(&missing_uri);
    assert_eq!(response["error"]["code"], json!(-32000));
    assert_eq!(response["error"]["data"]["code"], json!("not_found"));
    assert_eq!(response["error"]["data"]["details"], json!({}));

    // Malformed ordinal segment is invalid params; negative/invalid tool
    // ordinal is rejected by the adapter schema before calling Core.
    for uri in [
        format!("shiori://content/{asset_id}/{version_id}/attachment/xyz"),
        format!("shiori://content/{asset_id}/{version_id}/attachment/-1"),
        format!("shiori://content/{asset_id}/{version_id}/attachment/4294967296"),
    ] {
        let response = client.resources_read(&uri);
        assert_eq!(
            response["error"]["code"],
            json!(-32602),
            "uri {uri}: {response}"
        );
    }
    let bad_schema = client.tools_call(
        "read_content",
        json!({ "asset_id": asset_id, "ordinal": -1 }),
    );
    let error = assert_tool_error(&bad_schema, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("ordinal"));
    let bad_type = client.tools_call(
        "read_content",
        json!({ "asset_id": asset_id, "ordinal": "1" }),
    );
    let error = assert_tool_error(&bad_type, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("ordinal"));

    drop(client);
    fixture.stop();
}
