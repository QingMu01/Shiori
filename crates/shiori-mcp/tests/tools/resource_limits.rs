use super::support::*;
use super::*;

#[test]
fn resource_read_rejects_content_larger_than_limit() {
    let tmp = tempfile::tempdir().expect("tmp");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let samples_root = tmp.path().join("samples");
    let sample_dir = samples_root.join("large");
    fs::create_dir_all(&sample_dir).expect("sample dir");
    let png = large_noise_png(2304, 2304);
    assert!(
        png.len() > 16 * 1024 * 1024,
        "PNG must exceed 16 MiB: {}",
        png.len()
    );
    assert!(png.len() <= 64 * 1024 * 1024);
    fs::write(sample_dir.join("noise.png"), &png).expect("sample write");

    let (mut proc, mut admin) = start_core(&library, &runtime, &log, &[]);
    let root_id = add_root(&mut admin, &samples_root);
    let manifest = ImportManifest {
        items: vec![ImportManifestItem {
            source: "large/noise.png".to_string(),
            metadata: Some(MetadataFields::default()),
            frame_structure: Some(FrameStructureSpec {
                mode: FrameStructureMode::Single,
                grid: None,
                empty_keys: None,
                sequences: None,
                frames: None,
            }),
            files: None,
            placement: None,
        }],
    };
    let (_job_id, items) = commit_manifest(&mut admin, &root_id, manifest);
    let asset_id = items[0].asset_id.clone().expect("asset id");
    let version_id = items[0].version_id.clone().expect("version id");

    let session = issue_session(&mut admin, "large-content", CapabilityTier::ReadOnly);
    let mut client = McpClient::start(&runtime, &session.token);
    client.initialize_and_notify();
    let uri = format!("shiori://content/{asset_id}/{version_id}/primary");
    let response = client.resources_read(&uri);
    assert!(
        response.get("result").is_none() || response["result"].is_null(),
        "oversized resource must not return blob data: {response}"
    );
    assert_eq!(response["error"]["code"], json!(-32000));
    assert_eq!(response["error"]["message"], json!("resource read failed"));
    let data = &response["error"]["data"];
    assert_eq!(data["code"], json!("invalid_request"));
    assert_eq!(data["details"]["reason"], json!("content_too_large"));
    assert_eq!(data["details"]["max_bytes"], json!(16777216));
    assert_eq!(data["details"]["total_size"], json!(png.len() as u64));

    // Ranged read_content serves bytes past the 16 MiB boundary through
    // structuredContent.data_base64, and a final partial range stays non-image.
    let first = client.tools_call(
        "read_content",
        json!({ "asset_id": asset_id, "offset": 0, "max_bytes": 1024 }),
    );
    let first_result = tool_ok(&first);
    let first_structured = &first_result["structuredContent"];
    assert_eq!(first_structured["offset"], json!(0));
    assert_eq!(first_structured["bytes_returned"], json!(1024));
    assert_eq!(first_structured["truncated"], json!(true));
    assert_eq!(
        png_bytes(first_structured["data_base64"].as_str().unwrap()),
        png[..1024]
    );
    assert!(
        first_result["content"]
            .as_array()
            .unwrap()
            .iter()
            .all(|block| block["type"] != json!("image"))
    );

    let boundary_offset: u64 = 16 * 1024 * 1024;
    let boundary = client.tools_call(
        "read_content",
        json!({ "asset_id": asset_id, "offset": boundary_offset, "max_bytes": 1024 }),
    );
    let boundary_result = tool_ok(&boundary);
    let boundary_structured = &boundary_result["structuredContent"];
    assert_eq!(boundary_structured["offset"], json!(boundary_offset));
    assert_eq!(boundary_structured["bytes_returned"], json!(1024));
    assert_eq!(boundary_structured["truncated"], json!(true));
    assert_eq!(
        png_bytes(boundary_structured["data_base64"].as_str().unwrap()),
        png[boundary_offset as usize..boundary_offset as usize + 1024]
    );
    assert!(
        boundary_result["content"]
            .as_array()
            .unwrap()
            .iter()
            .all(|block| block["type"] != json!("image"))
    );

    let tail_offset = png.len() as u64 - 1024;
    let tail = client.tools_call(
        "read_content",
        json!({ "asset_id": asset_id, "offset": tail_offset, "max_bytes": 1024 }),
    );
    let tail_result = tool_ok(&tail);
    let tail_structured = &tail_result["structuredContent"];
    assert_eq!(tail_structured["offset"], json!(tail_offset));
    assert_eq!(tail_structured["bytes_returned"], json!(1024));
    assert_eq!(tail_structured["truncated"], json!(false));
    assert_eq!(
        png_bytes(tail_structured["data_base64"].as_str().unwrap()),
        png[png.len() - 1024..]
    );
    let tail_content = tail_result["content"].as_array().unwrap();
    assert!(
        tail_content
            .iter()
            .all(|block| block["type"] != json!("image"))
    );
    assert!(
        tail_content[0]["text"]
            .as_str()
            .unwrap()
            .contains("not the complete file")
    );

    drop(client);
    proc.stop();
}
