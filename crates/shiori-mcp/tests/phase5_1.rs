//! Phase 5.1 MCP tests: content inspection/preview tools, format filters,
//! content locations and the 21-tool surface.

mod common;

use common::{
    Fixture, McpClient, commit_manifest, issue_session, tool_names, wait_index_ready, write_file,
};
use serde_json::{Value, json};
use shiori_api::{
    AccessCollectionScope, AccessEffect, AccessFieldScope, AccessResourceScope,
    AccessRuleSetParams, CapabilityTier, ErrorCode, FileRole, FileSpec, ImportManifest,
    ImportManifestItem, PrincipalKind,
};
use shiori_testkit::tools::{require_tool_or_skip, which_tool as which};

fn tool_ok(response: &Value) -> Value {
    assert!(
        response.get("error").is_none() || response["error"].is_null(),
        "expected JSON-RPC success, got: {response}"
    );
    let result = &response["result"];
    assert_eq!(
        result["isError"],
        json!(false),
        "tool returned error: {result}"
    );
    result.clone()
}

fn tool_error(response: &Value) -> Value {
    assert!(
        response.get("error").is_none() || response["error"].is_null(),
        "expected tool error result, got JSON-RPC error: {response}"
    );
    let result = &response["result"];
    assert_eq!(
        result["isError"],
        json!(true),
        "expected tool error: {result}"
    );
    result["structuredContent"]["error"].clone()
}

fn assert_error(response: &Value, code: ErrorCode) -> Value {
    let error = tool_error(response);
    assert_eq!(
        error["code"],
        json!(code.as_str()),
        "unexpected error: {error}"
    );
    error
}

fn item(source: &str) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files: None,
        metadata: None,
        placement: None,
        frame_structure: None,
    }
}

fn atlas_png() -> Vec<u8> {
    let width = 32u32;
    let height = 16u32;
    let mut rgba = vec![0u8; (width * height * 4) as usize];
    for (index, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let x = index as u32 % width;
        *pixel = [
            (80 + x * 5) as u8,
            (60 + (index as u32 % height) * 8) as u8,
            140,
            255,
        ];
    }
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("png header");
        writer.write_image_data(&rgba).expect("png data");
    }
    output
}

fn crc32(data: &[u8]) -> u32 {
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

fn build_zip(name: &str, data: &[u8]) -> Vec<u8> {
    let name_bytes = name.as_bytes();
    let crc = crc32(data);
    let size = data.len() as u32;
    let mut out = Vec::new();
    out.extend_from_slice(b"PK\x03\x04");
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(name_bytes);
    out.extend_from_slice(data);
    let central_offset = out.len() as u32;
    let mut central = Vec::new();
    central.extend_from_slice(b"PK\x01\x02");
    central.extend_from_slice(&20u16.to_le_bytes());
    central.extend_from_slice(&20u16.to_le_bytes());
    central.extend_from_slice(&0u16.to_le_bytes());
    central.extend_from_slice(&0u16.to_le_bytes());
    central.extend_from_slice(&0u16.to_le_bytes());
    central.extend_from_slice(&0u16.to_le_bytes());
    central.extend_from_slice(&crc.to_le_bytes());
    central.extend_from_slice(&size.to_le_bytes());
    central.extend_from_slice(&size.to_le_bytes());
    central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
    central.extend_from_slice(&0u16.to_le_bytes());
    central.extend_from_slice(&0u16.to_le_bytes());
    central.extend_from_slice(&0u16.to_le_bytes());
    central.extend_from_slice(&0u16.to_le_bytes());
    central.extend_from_slice(&0u32.to_le_bytes());
    central.extend_from_slice(&0u32.to_le_bytes());
    central.extend_from_slice(name_bytes);
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn build_pdf() -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
        "<< /Length 68 >>\nstream\nBT /F1 12 Tf 72 720 Td (AlphaKeyword pdf page) Tj ET\nendstream".to_string(),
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

struct ContentFixture {
    fixture: Fixture,
    markdown: (String, String),
    csv: (String, String),
    srt: (String, String),
    html: (String, String),
    svg: (String, String),
    atlas: (String, String),
    pdf: (String, String),
    zip: (String, String),
}

fn setup_content_fixture() -> ContentFixture {
    let mut fixture = Fixture::setup();
    let root = fixture.samples.root.clone();
    write_file(
        &root,
        "docs/notes.md",
        b"# Title Heading\n\nFirst paragraph alpha here.\n\nSecond paragraph has beta.\n",
    );
    write_file(
        &root,
        "docs/data.csv",
        b"name,word\r\nA,alpha\r\nB,beta\r\nalpha,gamma\r\n",
    );
    write_file(
        &root,
        "docs/subs.srt",
        b"1\n00:00:01,000 --> 00:00:02,000\nalpha first cue\n\n2\n00:00:05,000 --> 00:00:06,500\nalpha second cue\n",
    );
    write_file(
        &root,
        "docs/page.html",
        b"<html><head><script>evil()</script></head><body><h1>Hello Heading</h1><p>Hello Static <b>World</b></p><a href=\"https://example.com\" onclick=\"bad()\">Link Text</a><img src=\"x.png\"></body></html>",
    );
    write_file(
        &root,
        "docs/vector.svg",
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"><title>Vector Title</title><script>alert(1)</script><text x=\"1.5\" y=\"2\" onclick=\"x()\">Vector Text</text><a href=\"https://example.com\"><text>Link Text</text></a><desc>Vector Desc</desc></svg>",
    );
    write_file(&root, "atlas/hero.png", &atlas_png());
    write_file(
        &root,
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
    write_file(&root, "bundle/doc.pdf", &build_pdf());
    write_file(
        &root,
        "bundle/archive.zip",
        &build_zip("folder/note.txt", b"zip keyword inside archive"),
    );
    let mut atlas_item = item("atlas/aseprite.json");
    atlas_item.files = Some(vec![FileSpec {
        role: FileRole::Texture,
        source: "atlas/hero.png".to_string(),
        name: Some("hero.png".to_string()),
    }]);
    let manifest = ImportManifest {
        items: vec![
            item("docs/notes.md"),
            item("docs/data.csv"),
            item("docs/subs.srt"),
            item("docs/page.html"),
            item("docs/vector.svg"),
            atlas_item,
            item("bundle/doc.pdf"),
            item("bundle/archive.zip"),
        ],
    };
    let (_job, items) = commit_manifest(&mut fixture.admin, &fixture.root_id, manifest);
    assert_eq!(items.len(), 8);
    wait_index_ready(&mut fixture.admin, 12);
    let pair = |index: usize| {
        (
            items[index].asset_id.clone().expect("asset id"),
            items[index].version_id.clone().expect("version id"),
        )
    };
    ContentFixture {
        fixture,
        markdown: pair(0),
        csv: pair(1),
        srt: pair(2),
        html: pair(3),
        svg: pair(4),
        atlas: pair(5),
        pdf: pair(6),
        zip: pair(7),
    }
}

#[test]
fn inspect_content_actions_formats_units_preview_and_errors() {
    let mut fixture = setup_content_fixture();
    let session = issue_session(
        &mut fixture.fixture.admin,
        "p51-inspect",
        CapabilityTier::ReadOnly,
    );
    let mut client = McpClient::start(&fixture.fixture.runtime, &session.token);
    client.initialize_and_notify();
    assert_inspect_content_validation(&mut client, &fixture);
    assert_inspect_formats(&mut client);
    assert_inspect_units_and_read_unit(&mut client, &fixture);
    assert_inspect_previews(&mut client, &fixture);
    assert_pdf_zip_content_availability(&mut client, &fixture);
    assert_content_read_search_and_facets(&mut client, &fixture);

    client.close_and_wait();
    fixture.fixture.stop();
}

fn assert_inspect_content_validation(client: &mut McpClient, fixture: &ContentFixture) {
    // action-specific validation happens before Core calls.
    let missing_action = client.tools_call("inspect_content", json!({}));
    let error = assert_error(&missing_action, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("action"));
    assert_eq!(error["details"]["reason"], json!("missing_field"));
    let bad_action = client.tools_call("inspect_content", json!({ "action": "explode" }));
    let error = assert_error(&bad_action, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("action"));
    assert_eq!(error["details"]["reason"], json!("invalid_value"));
    let formats_extra = client.tools_call(
        "inspect_content",
        json!({ "action": "formats", "asset_id": fixture.markdown.0 }),
    );
    let error = assert_error(&formats_extra, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("asset_id"));
    assert_eq!(error["details"]["reason"], json!("unknown_field"));
    let missing_id = client.tools_call(
        "inspect_content",
        json!({ "action": "inspect", "include_units": true }),
    );
    let error = assert_error(&missing_id, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("asset_id"));
    assert_eq!(error["details"]["reason"], json!("missing_field"));
    let missing_unit = client.tools_call(
        "inspect_content",
        json!({ "action": "read_unit", "asset_id": fixture.markdown.0 }),
    );
    let error = assert_error(&missing_unit, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("unit_id"));
    let over_limit = client.tools_call(
        "inspect_content",
        json!({ "action": "units", "asset_id": fixture.markdown.0, "limit": 201 }),
    );
    let error = assert_error(&over_limit, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("limit"));
    assert_eq!(error["details"]["reason"], json!("out_of_range"));
}

fn assert_inspect_formats(client: &mut McpClient) {
    // formats lists registry entries, supported versions, capabilities and tool availability.
    let formats = tool_ok(&client.tools_call("inspect_content", json!({ "action": "formats" })));
    let structured = &formats["structuredContent"];
    let format_ids: Vec<&str> = structured["formats"]
        .as_array()
        .unwrap()
        .iter()
        .map(|format| format["format_id"].as_str().unwrap())
        .collect();
    for expected in [
        "png",
        "aseprite_json",
        "markdown",
        "csv",
        "srt",
        "html",
        "svg",
        "pdf",
        "zip",
        "opaque",
    ] {
        assert!(format_ids.contains(&expected), "missing format {expected}");
    }
    let csv_format = structured["formats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|format| format["format_id"] == json!("csv"))
        .expect("csv format");
    assert_eq!(csv_format["supported_versions"], json!(["rfc4180"]));
    assert_eq!(csv_format["capabilities"]["parse"], json!(true));
    assert_eq!(csv_format["capabilities"]["locations"], json!(true));
    assert_eq!(csv_format["parser"]["id"], json!("shiori-csv"));
    let pdf_format = structured["formats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|format| format["format_id"] == json!("pdf"))
        .expect("pdf format");
    assert!(pdf_format["supported_versions"].as_array().unwrap().len() >= 5);
    let pdf_tool = pdf_format["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["id"] == json!("pdftotext"))
        .expect("pdftotext tool entry");
    assert_eq!(pdf_tool["available"], json!(which("pdftotext")));
    let class_ids: Vec<&str> = structured["asset_classes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|class| class["class_id"].as_str().unwrap())
        .collect();
    for expected in [
        "document",
        "bundle",
        "opaque",
        "static_image",
        "frame_sequence",
    ] {
        assert!(class_ids.contains(&expected), "missing class {expected}");
    }
    let formats_text = formats["content"][0]["text"].as_str().unwrap();
    assert!(formats_text.contains("format_id=csv"));
    assert!(formats_text.contains("supported_versions=[rfc4180]"));
    assert!(formats_text.contains("pdftotext"));
    assert!(formats_text.contains("capabilities=parse:true,preview:true"));
}

fn assert_inspect_units_and_read_unit(client: &mut McpClient, fixture: &ContentFixture) {
    // inspect returns capability, profile, summary and paged units.
    let inspect = tool_ok(&client.tools_call(
        "inspect_content",
        json!({
            "action": "inspect",
            "asset_id": fixture.markdown.0,
            "version_id": fixture.markdown.1,
            "include_units": true,
            "units_limit": 2
        }),
    ));
    let structured = &inspect["structuredContent"];
    assert_eq!(structured["profile"]["format_id"], json!("markdown"));
    assert_eq!(structured["profile"]["parse_state"], json!("parsed"));
    assert_eq!(structured["profile"]["preview_state"], json!("ready"));
    assert_eq!(structured["profile"]["parser_id"], json!("shiori-markdown"));
    assert_eq!(structured["capability"]["format_id"], json!("markdown"));
    assert_eq!(structured["capability"]["parse_state"], json!("parsed"));
    assert_eq!(structured["units_summary"]["total"], json!(3));
    assert_eq!(structured["units_summary"]["kinds"]["heading"], json!(1));
    let page1 = &structured["units"];
    assert_eq!(page1["items"].as_array().unwrap().len(), 2);
    assert_eq!(page1["has_more"], json!(true));
    let cursor = page1["next_cursor"]
        .as_str()
        .expect("next cursor")
        .to_string();
    let inspect_text = inspect["content"][0]["text"].as_str().unwrap();
    assert!(inspect_text.contains("format_id: markdown"));
    assert!(inspect_text.contains("parse_state: parsed"));
    assert!(inspect_text.contains("units_summary: total=3"));
    assert!(inspect_text.contains("tools:"));
    let paragraph = page1["items"][1].clone();
    assert_eq!(paragraph["kind"], json!("paragraph"));
    assert_eq!(paragraph["locator"]["kind"], json!("paragraph"));
    let paragraph_unit_id = paragraph["unit_id"].as_str().unwrap().to_string();

    // The explicit page unit gives a stable locator and truncated preview.
    let units_page2 = tool_ok(&client.tools_call(
        "inspect_content",
        json!({
            "action": "units",
            "asset_id": fixture.markdown.0,
            "limit": 2,
            "cursor": cursor
        }),
    ));
    assert_eq!(
        units_page2["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(units_page2["structuredContent"]["has_more"], json!(false));
    assert!(
        units_page2["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("locator=")
    );
    let paragraph_units = tool_ok(&client.tools_call(
        "inspect_content",
        json!({
            "action": "units",
            "asset_id": fixture.markdown.0,
            "kind": "paragraph"
        }),
    ));
    assert_eq!(paragraph_units["structuredContent"]["total"], json!(2));
    let invalid_cursor = client.tools_call(
        "inspect_content",
        json!({
            "action": "units",
            "asset_id": fixture.markdown.0,
            "limit": 2,
            "cursor": "not-a-valid-cursor"
        }),
    );
    let error = assert_error(&invalid_cursor, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["reason"], json!("invalid_cursor"));

    // read_unit returns a character range and respects offset/truncation.
    let read = tool_ok(&client.tools_call(
        "inspect_content",
        json!({
            "action": "read_unit",
            "asset_id": fixture.markdown.0,
            "unit_id": paragraph_unit_id,
            "offset": 0,
            "max_chars": 5
        }),
    ));
    let structured = &read["structuredContent"];
    assert_eq!(structured["chars_returned"], json!(5));
    assert_eq!(structured["truncated"], json!(true));
    assert_eq!(structured["text"], json!("First"));
    assert_eq!(structured["locator"]["kind"], json!("paragraph"));
    let read_text = read["content"][0]["text"].as_str().unwrap();
    assert!(read_text.contains("chars_returned: 5"));
    assert!(read_text.contains("truncated: true"));
    assert!(read_text.contains("locator:"));
    assert!(read_text.contains("First"));
    let read_rest = tool_ok(&client.tools_call(
        "inspect_content",
        json!({
            "action": "read_unit",
            "asset_id": fixture.markdown.0,
            "unit_id": paragraph_unit_id,
            "offset": 5,
            "max_chars": 100
        }),
    ));
    assert_eq!(read_rest["structuredContent"]["truncated"], json!(false));
    assert!(
        read_rest["structuredContent"]["text"]
            .as_str()
            .unwrap()
            .starts_with(" paragraph")
    );
    let out_of_range = client.tools_call(
        "inspect_content",
        json!({
            "action": "read_unit",
            "asset_id": fixture.markdown.0,
            "unit_id": paragraph_unit_id,
            "offset": 100000
        }),
    );
    let error = assert_error(&out_of_range, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("offset"));
    assert_eq!(error["details"]["reason"], json!("out_of_range"));
    let missing_unit_id = client.tools_call(
        "inspect_content",
        json!({
            "action": "read_unit",
            "asset_id": fixture.markdown.0,
            "unit_id": "cu_ffffffffffffffffffffffff"
        }),
    );
    assert_error(&missing_unit_id, ErrorCode::NotFound);
    let wrong_version = client.tools_call(
        "inspect_content",
        json!({
            "action": "inspect",
            "asset_id": fixture.markdown.0,
            "version_id": fixture.csv.1
        }),
    );
    assert_error(&wrong_version, ErrorCode::NotFound);
}

fn assert_inspect_previews(client: &mut McpClient, fixture: &ContentFixture) {
    // preview: markdown text blocks, CSV sheets, SRT time filter, HTML/SVG sanitized.
    let md_preview = tool_ok(&client.tools_call(
        "inspect_content",
        json!({
            "action": "preview",
            "asset_id": fixture.markdown.0,
            "max_chars": 256
        }),
    ));
    assert_eq!(
        md_preview["structuredContent"]["kind"],
        json!("document_text")
    );
    assert!(
        !md_preview["structuredContent"]["blocks"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        md_preview["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("kind: document_text")
    );
    let csv_preview = tool_ok(&client.tools_call(
        "inspect_content",
        json!({ "action": "preview", "asset_id": fixture.csv.0 }),
    ));
    assert_eq!(csv_preview["structuredContent"]["kind"], json!("table"));
    assert_eq!(
        csv_preview["structuredContent"]["sheets"][0]["columns"],
        json!(2)
    );
    assert_eq!(
        csv_preview["structuredContent"]["sheets"][0]["rows"][1],
        json!(["A", "alpha"])
    );
    let srt_preview = tool_ok(&client.tools_call(
        "inspect_content",
        json!({ "action": "preview", "asset_id": fixture.srt.0, "time_ms": 1500 }),
    ));
    assert_eq!(srt_preview["structuredContent"]["kind"], json!("subtitles"));
    let cues = srt_preview["structuredContent"]["cues"].as_array().unwrap();
    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0]["start_ms"], json!(1000));
    assert!(cues[0]["text"].as_str().unwrap().contains("alpha first"));
    let html_preview = tool_ok(&client.tools_call(
        "inspect_content",
        json!({ "action": "preview", "asset_id": fixture.html.0, "max_chars": 64 }),
    ));
    assert_eq!(
        html_preview["structuredContent"]["kind"],
        json!("document_text")
    );
    let html_text = html_preview["content"][0]["text"].as_str().unwrap();
    for forbidden in ["evil", "<script", "onclick", "https://"] {
        assert!(
            !html_text.contains(forbidden),
            "HTML preview leaked {forbidden}: {html_text}"
        );
    }
    for block in html_preview["structuredContent"]["blocks"]
        .as_array()
        .unwrap()
    {
        let text = block["text"].as_str().unwrap();
        assert!(!text.contains("evil") && !text.contains("<script"));
    }
    let svg_preview = tool_ok(&client.tools_call(
        "inspect_content",
        json!({ "action": "preview", "asset_id": fixture.svg.0 }),
    ));
    let svg_text = svg_preview["content"][0]["text"].as_str().unwrap();
    for forbidden in ["alert", "onclick", "https://", "<script"] {
        assert!(
            !svg_text.contains(forbidden),
            "SVG preview leaked {forbidden}: {svg_text}"
        );
    }
    assert!(svg_text.contains("Vector Title"));
    // Atlas frame packages preview through previews.get, not content preview.
    let atlas_inspect = tool_ok(&client.tools_call(
        "inspect_content",
        json!({ "action": "inspect", "asset_id": fixture.atlas.0, "include_units": true }),
    ));
    assert_eq!(
        atlas_inspect["structuredContent"]["profile"]["format_id"],
        json!("aseprite_json")
    );
    assert_eq!(
        atlas_inspect["structuredContent"]["capability"]["preview_via"],
        json!("previews.get")
    );
    assert_eq!(
        atlas_inspect["structuredContent"]["units_summary"]["total"],
        json!(0)
    );
    let atlas_preview = tool_ok(&client.tools_call(
        "inspect_content",
        json!({ "action": "preview", "asset_id": fixture.atlas.0 }),
    ));
    assert_eq!(
        atlas_preview["structuredContent"]["kind"],
        json!("unsupported")
    );
    assert_eq!(
        atlas_preview["structuredContent"]["capability"]["preview_via"],
        json!("previews.get")
    );
    let frame_asset_preview = tool_ok(&client.tools_call(
        "inspect_content",
        json!({ "action": "preview", "asset_id": fixture.fixture.a.asset_id }),
    ));
    assert_eq!(
        frame_asset_preview["structuredContent"]["kind"],
        json!("unsupported")
    );
    assert_eq!(
        frame_asset_preview["structuredContent"]["capability"]["preview_via"],
        json!("previews.get")
    );
    // get_previews keeps the stable unsupported_type error for non-frame documents.
    let unsupported = client.tools_call(
        "get_previews",
        json!({ "asset_id": fixture.markdown.0, "kind": "contact_sheet" }),
    );
    let error = assert_error(&unsupported, ErrorCode::UnsupportedType);
    assert_eq!(error["details"]["reason"], json!("unsupported_asset_class"));
    assert_eq!(error["details"]["preview_method"], json!("content.preview"));
    assert!(unsupported["result"].get("structuredContent").unwrap()["preview"].is_null());
}

fn assert_pdf_zip_content_availability(client: &mut McpClient, fixture: &ContentFixture) {
    // PDF/ZIP preview and parse_state follow external tool availability.
    let pdf_inspect = tool_ok(&client.tools_call(
        "inspect_content",
        json!({ "action": "inspect", "asset_id": fixture.pdf.0, "include_units": true }),
    ));
    if require_tool_or_skip("pdftotext", "phase5_1 MCP pdf content") {
        assert_eq!(
            pdf_inspect["structuredContent"]["profile"]["parse_state"],
            json!("parsed")
        );
        assert_eq!(
            pdf_inspect["structuredContent"]["units_summary"]["total"],
            json!(1)
        );
        let pdf_preview = tool_ok(&client.tools_call(
            "inspect_content",
            json!({ "action": "preview", "asset_id": fixture.pdf.0 }),
        ));
        assert_eq!(
            pdf_preview["structuredContent"]["preview_state"],
            json!("ready")
        );
        assert!(
            pdf_preview["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("AlphaKeyword")
        );
    } else {
        assert_eq!(
            pdf_inspect["structuredContent"]["profile"]["parse_state"],
            json!("tool_missing")
        );
        assert_eq!(
            pdf_inspect["structuredContent"]["profile"]["preview_state"],
            json!("tool_missing")
        );
        assert_eq!(
            pdf_inspect["structuredContent"]["units_summary"]["total"],
            json!(0)
        );
        assert!(
            pdf_inspect["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("tool_missing")
        );
        let pdf_preview = tool_ok(&client.tools_call(
            "inspect_content",
            json!({ "action": "preview", "asset_id": fixture.pdf.0 }),
        ));
        assert_eq!(
            pdf_preview["structuredContent"]["kind"],
            json!("document_text")
        );
        let empty_blocks = pdf_preview["structuredContent"]
            .get("blocks")
            .and_then(Value::as_array)
            .is_none_or(|blocks| blocks.is_empty());
        assert!(empty_blocks, "pdf preview: {pdf_preview}");
        assert_eq!(
            pdf_preview["structuredContent"]["preview_state"],
            json!("tool_missing")
        );
        assert!(
            pdf_preview["structuredContent"]["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|warning| warning["code"] == json!("tool_missing"))
        );
    }
    let zip_inspect = tool_ok(&client.tools_call(
        "inspect_content",
        json!({ "action": "inspect", "asset_id": fixture.zip.0, "include_units": true }),
    ));
    assert_eq!(
        zip_inspect["structuredContent"]["profile"]["format_id"],
        json!("zip")
    );
    if require_tool_or_skip("unzip", "phase5_1 MCP zip content") {
        assert_eq!(
            zip_inspect["structuredContent"]["profile"]["parse_state"],
            json!("parsed")
        );
    } else {
        assert_eq!(
            zip_inspect["structuredContent"]["profile"]["parse_state"],
            json!("tool_missing")
        );
    }
    let zip_preview = tool_ok(&client.tools_call(
        "inspect_content",
        json!({ "action": "preview", "asset_id": fixture.zip.0 }),
    ));
    assert_eq!(
        zip_preview["structuredContent"]["kind"],
        json!("archive_entries")
    );
    assert_eq!(
        zip_preview["structuredContent"]["entries"][0]["path"],
        json!("folder/note.txt")
    );
    assert_eq!(
        zip_preview["structuredContent"]["entries"][0]["directory"],
        json!(false)
    );
}

fn assert_content_read_search_and_facets(client: &mut McpClient, fixture: &ContentFixture) {
    // read_content works for non-image documents (byte range and full text).
    let raw = tool_ok(&client.tools_call(
        "read_content",
        json!({ "asset_id": fixture.markdown.0, "offset": 0, "max_bytes": 12 }),
    ));
    assert_eq!(raw["structuredContent"]["bytes_returned"], json!(12));
    assert_eq!(raw["structuredContent"]["truncated"], json!(true));
    assert!(raw["structuredContent"]["data_base64"].is_string());
    let full =
        tool_ok(&client.tools_call("read_content", json!({ "asset_id": fixture.markdown.0 })));
    assert_eq!(full["structuredContent"]["mime"], json!("text/markdown"));
    assert!(full["structuredContent"].get("data_base64").is_none());
    assert_eq!(full["content"][1]["type"], json!("text"));

    // search filters by format and returns locatable content hits.
    let csv_search = tool_ok(&client.tools_call(
        "search_assets",
        json!({
            "query": "alpha",
            "filters": { "format_id": "csv" }
        }),
    ));
    assert_eq!(
        csv_search["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let card = &csv_search["structuredContent"]["items"][0];
    assert_eq!(card["asset_id"], json!(fixture.csv.0));
    let locations = card["content_locations"]
        .as_array()
        .expect("content locations");
    assert_eq!(locations.len(), 2);
    assert_eq!(locations[0]["locator"]["cell"], json!("B2"));
    assert_eq!(locations[1]["locator"]["cell"], json!("A4"));
    assert!(
        card["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason["kind"] == json!("content"))
    );
    let card_text = &csv_search["content"][1]["text"];
    assert!(card_text.as_str().unwrap().contains("content_location[0]"));
    assert!(card_text.as_str().unwrap().contains("locator="));
    let subtype_search = tool_ok(&client.tools_call(
        "search_assets",
        json!({
            "query": "alpha",
            "filters": { "format_subtype": "csv" }
        }),
    ));
    assert_eq!(
        subtype_search["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let srt_search = tool_ok(&client.tools_call(
        "search_assets",
        json!({
            "query": "alpha",
            "filters": { "format_id": "srt" }
        }),
    ));
    let srt_locations = srt_search["structuredContent"]["items"][0]["content_locations"]
        .as_array()
        .expect("srt locations");
    let starts: Vec<i64> = srt_locations
        .iter()
        .map(|location| location["locator"]["start_ms"].as_i64().unwrap())
        .collect();
    assert_eq!(starts, vec![1000, 5000]);

    // list_facets supports explicit format facets.
    let facets = tool_ok(&client.tools_call(
        "list_facets",
        json!({
            "filters": { "asset_class": "document" },
            "fields": ["format_id", "format_subtype"]
        }),
    ));
    let fields = facets["structuredContent"]["fields"].as_array().unwrap();
    let format_field = fields
        .iter()
        .find(|field| field["name"] == json!("format_id"))
        .expect("format_id facet");
    let values: Vec<&str> = format_field["values"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value["value"].as_str().unwrap())
        .collect();
    for expected in ["markdown", "csv", "srt", "html", "svg"] {
        assert!(
            values.contains(&expected),
            "format facet missing {expected}: {values:?}"
        );
    }
}

#[test]
fn inspect_content_hidden_asset_and_restricted_access() {
    let mut fixture = setup_content_fixture();
    // Allow the restricted principal to read only the markdown asset.
    fixture
        .fixture
        .admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "p51-restricted".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![fixture.markdown.0.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            Some("p51-acl"),
        )
        .expect("set access rule");
    let restricted = shiori_api::IssueSessionParams {
        principal: shiori_api::PrincipalRef {
            kind: PrincipalKind::Ai,
            id: "p51-restricted".to_string(),
            display_name: None,
        },
        adapter: "mcp".to_string(),
        client_name: Some("p51-restricted-client".to_string()),
        tier: Some(CapabilityTier::ReadOnly),
        scope: None,
        ttl_seconds: Some(3600),
        quota: None,
    };
    let session = fixture
        .fixture
        .admin
        .admin_session_issue(&restricted)
        .expect("issue restricted session");
    let mut client = McpClient::start(&fixture.fixture.runtime, &session.token);
    client.initialize_and_notify();

    // Visible asset works; hidden assets return the generic not_found without leaking.
    let inspect = tool_ok(&client.tools_call(
        "inspect_content",
        json!({
            "action": "inspect",
            "asset_id": fixture.markdown.0,
            "include_units": true
        }),
    ));
    assert_eq!(
        inspect["structuredContent"]["profile"]["format_id"],
        json!("markdown")
    );
    let hidden_asset = &fixture.csv.0;
    for arguments in [
        json!({ "action": "inspect", "asset_id": hidden_asset }),
        json!({ "action": "units", "asset_id": hidden_asset }),
        json!({ "action": "read_unit", "asset_id": hidden_asset, "unit_id": "cu_0123456789abcdef01234567" }),
        json!({ "action": "preview", "asset_id": hidden_asset }),
    ] {
        let response = client.tools_call("inspect_content", arguments.clone());
        let error = assert_error(&response, ErrorCode::NotFound);
        assert_eq!(error["message"], json!("resource not found"), "{arguments}");
        assert_eq!(error["details"], json!({}), "{arguments}");
        assert_eq!(
            response["result"]["content"][0]["text"],
            json!("not_found: resource not found")
        );
    }
    let hidden_search = tool_ok(&client.tools_call(
        "search_assets",
        json!({
            "query": "alpha",
            "filters": { "format_id": "csv" }
        }),
    ));
    assert!(
        hidden_search["structuredContent"]["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Validation still happens in the adapter before Core for known actions.
    let unknown = client.tools_call(
        "inspect_content",
        json!({ "action": "preview", "asset_id": hidden_asset, "cursor": "x" }),
    );
    let error = assert_error(&unknown, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("cursor"));
    assert_eq!(error["details"]["reason"], json!("unknown_field"));

    client.close_and_wait();
    fixture.fixture.stop();
}

#[test]
fn tools_surface_21_and_inspect_schema() {
    let mut fixture = Fixture::setup();
    let ro = issue_session(&mut fixture.admin, "p51-ro", CapabilityTier::ReadOnly);
    let mw = issue_session(&mut fixture.admin, "p51-mw", CapabilityTier::MetadataWrite);
    let fw = issue_session(
        &mut fixture.admin,
        "p51-fw",
        CapabilityTier::FullContentWrite,
    );
    for (session, expected) in [(&ro, 13usize), (&mw, 15), (&fw, 21)] {
        let mut client = McpClient::start(&fixture.runtime, &session.token);
        client.initialize_and_notify();
        let names = tool_names(&mut client);
        assert_eq!(names.len(), expected, "tool surface: {names:?}");
        assert!(names.iter().any(|name| name == "inspect_content"));
        let caps = tool_ok(&client.tools_call("get_capabilities", json!({})));
        assert_eq!(
            caps["structuredContent"]["visible_tools"]
                .as_array()
                .unwrap()
                .len(),
            expected
        );
        if expected == 13 {
            let listed = client.request("tools/list", json!({}));
            let tools = listed["result"]["tools"].as_array().unwrap();
            let inspect = tools
                .iter()
                .find(|tool| tool["name"] == json!("inspect_content"))
                .expect("inspect_content tool");
            assert_eq!(inspect["inputSchema"]["required"], json!(["action"]));
            assert_eq!(
                inspect["inputSchema"]["properties"]["action"]["enum"],
                json!([
                    "formats",
                    "inspect",
                    "units",
                    "read_unit",
                    "preview",
                    "audition"
                ])
            );
            assert_eq!(inspect["inputSchema"]["additionalProperties"], json!(false));
            let search = tools
                .iter()
                .find(|tool| tool["name"] == json!("search_assets"))
                .expect("search_assets");
            let filters = &search["inputSchema"]["properties"]["filters"]["properties"];
            assert!(filters.get("format_id").is_some());
            assert!(filters.get("format_subtype").is_some());
            let facets = tools
                .iter()
                .find(|tool| tool["name"] == json!("list_facets"))
                .expect("list_facets");
            let values = facets["inputSchema"]["properties"]["fields"]["items"]["enum"]
                .as_array()
                .unwrap();
            assert!(values.iter().any(|value| value == &json!("format_id")));
            assert!(values.iter().any(|value| value == &json!("format_subtype")));
        }
        drop(client);
    }
    fixture.stop();
}
