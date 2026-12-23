//! Phase 5.1 CLI tests: content formats/inspect/units/read-unit/preview,
//! non-PNG file package import, search locations and tool-missing degradation.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};

fn shiori_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_shiori"))
}

fn core_bin() -> PathBuf {
    let shiori = shiori_bin();
    let parent = shiori.parent().expect("shiori binary parent");
    let candidate = parent.join(if cfg!(windows) {
        "shiori-core.exe"
    } else {
        "shiori-core"
    });
    if candidate.is_file() {
        candidate
    } else {
        panic!(
            "shiori-core binary not found at {}; run cargo test --workspace",
            candidate.display()
        );
    }
}

fn run_shiori(runtime: &Path, args: &[&str]) -> Output {
    run_shiori_env(runtime, args, &[])
}

fn run_shiori_env(runtime: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(shiori_bin());
    command
        .arg("--runtime-dir")
        .arg(runtime)
        .args(args)
        .env("SHIORI_CORE_BIN", core_bin());
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().expect("run shiori")
}

fn parse_json(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "command failed: status={} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "invalid JSON output ({error}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

fn run_json(runtime: &Path, args: &[&str]) -> Value {
    parse_json(&run_shiori(runtime, args))
}

fn run_json_env(runtime: &Path, args: &[&str], envs: &[(&str, &str)]) -> Value {
    parse_json(&run_shiori_env(runtime, args, envs))
}

fn run_text(runtime: &Path, args: &[&str]) -> String {
    let output = run_shiori(runtime, args);
    assert!(
        output.status.success(),
        "command failed: status={} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stop_core(runtime: &Path) {
    let _ = run_shiori(runtime, &["core", "stop", "--json"]);
}

fn write_file(root: &Path, relative: &str, bytes: &[u8]) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent dir");
    }
    fs::write(path, bytes).expect("write sample");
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

fn import_documents(runtime: &Path, tmp: &Path, library: &Path) -> (String, Value) {
    let samples = tmp.join("samples");
    write_file(
        &samples,
        "docs/notes.md",
        b"# Title Heading\n\nFirst paragraph alpha here.\n\nSecond paragraph has beta.\n",
    );
    write_file(
        &samples,
        "docs/data.csv",
        b"name,word\r\nA,alpha\r\nB,beta\r\nalpha,gamma\r\n",
    );
    write_file(
        &samples,
        "docs/subs.srt",
        b"1\n00:00:01,000 --> 00:00:02,000\nalpha first cue\n\n2\n00:00:05,000 --> 00:00:06,500\nalpha second cue\n",
    );
    write_file(
        &samples,
        "docs/page.html",
        b"<html><head><script>evil()</script></head><body><h1>Hello Heading</h1><p>Hello Static <b>World</b></p><a href=\"https://example.com\" onclick=\"bad()\">Link Text</a><img src=\"x.png\"></body></html>",
    );
    write_file(
        &samples,
        "docs/vector.svg",
        b"<svg xmlns=\"http://www.w3.org/2000/svg\"><title>Vector Title</title><script>alert(1)</script><text x=\"1.5\" y=\"2\" onclick=\"x()\">Vector Text</text><a href=\"https://example.com\"><text>Link Text</text></a><desc>Vector Desc</desc></svg>",
    );
    write_file(
        &samples,
        "docs/plain.txt",
        b"Plain document alpha with UTF-8 text \xE4\xB8\x96\xE7\x95\x8C\n",
    );
    let manifest_path = tmp.join("manifest.json");
    fs::write(
        &manifest_path,
        serde_json::to_vec(&json!({
            "items": [
                { "source": "docs/notes.md", "metadata": { "title": "Markdown notes" } },
                { "source": "docs/data.csv", "metadata": { "title": "CSV table" } },
                { "source": "docs/subs.srt", "metadata": { "title": "Subtitle cues" } },
                { "source": "docs/page.html", "metadata": { "title": "HTML page" } },
                { "source": "docs/vector.svg", "metadata": { "title": "SVG vector" } },
                { "source": "docs/plain.txt", "metadata": { "title": "Plain text" } }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let started = run_json(
        runtime,
        &[
            "core",
            "start",
            "--library",
            library.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(started["started"], json!(true));
    let root = run_json(
        runtime,
        &["import-root", "add", samples.to_str().unwrap(), "--json"],
    );
    let root_id = root["root"]["root_id"].as_str().unwrap().to_string();
    let plan = run_json(
        runtime,
        &[
            "import",
            "plan",
            "--root-id",
            &root_id,
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(plan["success_count"], json!(6), "plan: {plan}");
    assert_eq!(plan["failure_count"], json!(0), "plan: {plan}");
    assert_eq!(plan["items"][0]["draft"]["asset_class"], json!("document"));
    assert_eq!(
        plan["items"][0]["draft"]["frame_structure_summary"]["mode"],
        json!("none")
    );
    let draft_id = plan["draft_id"].as_str().unwrap().to_string();
    let commit = run_json(
        runtime,
        &[
            "import",
            "commit",
            "--draft-id",
            &draft_id,
            "--wait",
            "--json",
        ],
    );
    assert_eq!(commit["status"], json!("succeeded"), "commit: {commit}");
    let items = &commit["result"]["import_commit"]["items"];
    assert_eq!(items.as_array().unwrap().len(), 6);
    (root_id, items.clone())
}

fn wait_ready(runtime: &Path, items: &Value) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let search = run_json(
            runtime,
            &[
                "search",
                "--filters",
                "{\"asset_class\":\"document\"}",
                "--json",
            ],
        );
        let coverage = &search["retrieval"]["coverage"];
        if coverage["total_active"] == json!(6)
            && coverage["lexical_indexed"] == json!(6)
            && coverage["derived_features_indexed"] == json!(6)
        {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "index not ready: {search} items={items}"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[test]
fn cli_content_formats_inspect_units_read_unit_preview_search_and_read() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let (root_id, items) = import_documents(&runtime, tmp.path(), &library);
    let asset_id = |index: usize| items[index]["asset_id"].as_str().unwrap().to_string();
    let version_id = |index: usize| items[index]["version_id"].as_str().unwrap().to_string();
    let md = asset_id(0);
    let csv = asset_id(1);
    let srt = asset_id(2);
    let html = asset_id(3);
    let svg = asset_id(4);
    let _txt = asset_id(5);
    wait_ready(&runtime, &items);

    // content.formats reports supported versions, capabilities and tool availability.
    let formats = run_json(&runtime, &["content", "formats", "--json"]);
    let format_list = formats["formats"].as_array().unwrap();
    for expected in [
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
        assert!(
            format_list
                .iter()
                .any(|format| format["format_id"] == json!(expected)),
            "missing format {expected}"
        );
    }
    let csv_format = format_list
        .iter()
        .find(|format| format["format_id"] == json!("csv"))
        .unwrap();
    assert_eq!(csv_format["supported_versions"], json!(["rfc4180"]));
    assert_eq!(csv_format["capabilities"]["locations"], json!(true));
    assert_eq!(csv_format["parser"]["id"], json!("shiori-csv"));
    let pdf_format = format_list
        .iter()
        .find(|format| format["format_id"] == json!("pdf"))
        .unwrap();
    let pdf_tools = pdf_format["tools"].as_array().unwrap();
    assert!(
        pdf_tools
            .iter()
            .any(|tool| tool["id"] == json!("pdftotext"))
    );
    let class_ids: Vec<&str> = formats["asset_classes"]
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
    let formats_text = run_text(&runtime, &["content", "formats"]);
    assert!(formats_text.contains("format_id=csv"));
    assert!(formats_text.contains("supported_versions=[rfc4180]"));
    assert!(formats_text.contains("pdftotext"));
    assert!(formats_text.contains("capabilities=parse:true,preview:true"));

    // content.inspect with units and profile.
    let inspect = run_json(
        &runtime,
        &[
            "content",
            "inspect",
            "--asset-id",
            &md,
            "--version-id",
            &version_id(0),
            "--include-units",
            "--units-limit",
            "2",
            "--json",
        ],
    );
    let profile = &inspect["profile"];
    assert_eq!(profile["format_id"], json!("markdown"));
    assert_eq!(profile["parse_state"], json!("parsed"));
    assert_eq!(profile["preview_state"], json!("ready"));
    assert_eq!(profile["parser_id"], json!("shiori-markdown"));
    assert_eq!(profile["parser_version"], json!("1"));
    assert_eq!(inspect["capability"]["format_id"], json!("markdown"));
    assert_eq!(inspect["capability"]["parse_state"], json!("parsed"));
    assert_eq!(inspect["units_summary"]["total"], json!(3));
    assert_eq!(inspect["units"]["items"].as_array().unwrap().len(), 2);
    assert_eq!(inspect["units"]["has_more"], json!(true));
    let cursor = inspect["units"]["next_cursor"]
        .as_str()
        .expect("cursor")
        .to_string();
    assert!(!cursor.is_empty());
    let inspect_text = run_text(
        &runtime,
        &["content", "inspect", "--asset-id", &md, "--include-units"],
    );
    assert!(inspect_text.contains("format_id: markdown"));
    assert!(inspect_text.contains("parse_state: parsed"));
    assert!(inspect_text.contains("tools:"));
    assert!(inspect_text.contains("Units summary: total=3"));
    assert!(inspect_text.contains("locator="));
    let inspect_no_units = run_json(
        &runtime,
        &["content", "inspect", "--asset-id", &md, "--json"],
    );
    assert!(inspect_no_units.get("units").is_none() || inspect_no_units["units"].is_null());

    // content.units pagination, kind filter and stable locators.
    let paragraphs = run_json(
        &runtime,
        &[
            "content",
            "units",
            "--asset-id",
            &md,
            "--kind",
            "paragraph",
            "--limit",
            "1",
            "--json",
        ],
    );
    assert_eq!(paragraphs["total"], json!(2));
    assert_eq!(paragraphs["items"].as_array().unwrap().len(), 1);
    assert_eq!(paragraphs["has_more"], json!(true));
    let paragraph = paragraphs["items"][0].clone();
    assert_eq!(paragraph["kind"], json!("paragraph"));
    assert_eq!(paragraph["locator"]["kind"], json!("paragraph"));
    let paragraph_unit_id = paragraph["unit_id"].as_str().unwrap().to_string();
    let next_cursor = paragraphs["next_cursor"].as_str().unwrap().to_string();
    let second_page = run_json(
        &runtime,
        &[
            "content",
            "units",
            "--asset-id",
            &md,
            "--kind",
            "paragraph",
            "--limit",
            "1",
            "--cursor",
            &next_cursor,
            "--json",
        ],
    );
    assert_eq!(second_page["items"].as_array().unwrap().len(), 1);
    assert_eq!(second_page["has_more"], json!(false));
    assert_ne!(second_page["items"][0]["unit_id"], json!(paragraph_unit_id));
    let units_text = run_text(
        &runtime,
        &[
            "content",
            "units",
            "--asset-id",
            &md,
            "--kind",
            "paragraph",
            "--limit",
            "1",
        ],
    );
    assert!(units_text.contains("total=2"));
    assert!(units_text.contains("locator="));
    // Cursor bound to kind/limit; mismatched cursor fails cleanly.
    let bad_cursor = run_shiori(
        &runtime,
        &[
            "content",
            "units",
            "--asset-id",
            &md,
            "--kind",
            "heading",
            "--limit",
            "1",
            "--cursor",
            &next_cursor,
            "--json",
        ],
    );
    assert!(!bad_cursor.status.success());
    let stderr = String::from_utf8_lossy(&bad_cursor.stderr);
    assert!(stderr.contains("invalid_cursor"), "stderr: {stderr}");

    // content.read-unit character range, truncation and bounds.
    let read = run_json(
        &runtime,
        &[
            "content",
            "read-unit",
            "--asset-id",
            &md,
            "--unit-id",
            &paragraph_unit_id,
            "--offset",
            "0",
            "--max-chars",
            "5",
            "--json",
        ],
    );
    assert_eq!(read["chars_returned"], json!(5));
    assert_eq!(read["total_chars"], json!(27));
    assert_eq!(read["truncated"], json!(true));
    assert_eq!(read["text"], json!("First"));
    assert_eq!(read["locator"]["kind"], json!("paragraph"));
    let read_text = run_text(
        &runtime,
        &[
            "content",
            "read-unit",
            "--asset-id",
            &md,
            "--unit-id",
            &paragraph_unit_id,
            "--offset",
            "5",
            "--max-chars",
            "100",
        ],
    );
    assert!(read_text.contains("truncated=false"));
    assert!(read_text.contains(" paragraph alpha"));
    let out_of_range = run_shiori(
        &runtime,
        &[
            "content",
            "read-unit",
            "--asset-id",
            &md,
            "--unit-id",
            &paragraph_unit_id,
            "--offset",
            "9999",
            "--json",
        ],
    );
    assert!(!out_of_range.status.success());
    let stderr = String::from_utf8_lossy(&out_of_range.stderr);
    assert!(stderr.contains("out_of_range"), "stderr: {stderr}");
    let hidden_version = run_shiori(
        &runtime,
        &[
            "content",
            "inspect",
            "--asset-id",
            &md,
            "--version-id",
            &version_id(1),
            "--json",
        ],
    );
    assert!(!hidden_version.status.success());
    assert!(String::from_utf8_lossy(&hidden_version.stderr).contains("not_found"));

    // content.preview: table, subtitles, sanitized HTML/SVG and unit filter.
    let csv_preview = run_json(
        &runtime,
        &["content", "preview", "--asset-id", &csv, "--json"],
    );
    assert_eq!(csv_preview["kind"], json!("table"));
    assert_eq!(csv_preview["sheets"][0]["columns"], json!(2));
    assert_eq!(csv_preview["sheets"][0]["rows"][1], json!(["A", "alpha"]));
    let srt_preview = run_json(
        &runtime,
        &[
            "content",
            "preview",
            "--asset-id",
            &srt,
            "--time-ms",
            "1500",
            "--json",
        ],
    );
    assert_eq!(srt_preview["kind"], json!("subtitles"));
    let cues = srt_preview["cues"].as_array().unwrap();
    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0]["start_ms"], json!(1000));
    assert!(cues[0]["text"].as_str().unwrap().contains("alpha first"));
    let html_preview = run_json(
        &runtime,
        &[
            "content",
            "preview",
            "--asset-id",
            &html,
            "--max-chars",
            "64",
            "--json",
        ],
    );
    assert_eq!(html_preview["kind"], json!("document_text"));
    let html_preview_text = run_text(
        &runtime,
        &[
            "content",
            "preview",
            "--asset-id",
            &html,
            "--max-chars",
            "64",
        ],
    );
    for forbidden in ["evil", "<script", "onclick", "https://"] {
        assert!(
            !html_preview_text.contains(forbidden),
            "HTML preview leaked {forbidden}: {html_preview_text}"
        );
    }
    for block in html_preview["blocks"].as_array().unwrap() {
        let text = block["text"].as_str().unwrap();
        assert!(!text.contains("evil") && !text.contains("<script"));
    }
    let svg_preview = run_json(
        &runtime,
        &["content", "preview", "--asset-id", &svg, "--json"],
    );
    let svg_preview_text = run_text(&runtime, &["content", "preview", "--asset-id", &svg]);
    for forbidden in ["alert", "onclick", "https://", "<script"] {
        assert!(
            !svg_preview_text.contains(forbidden),
            "SVG preview leaked {forbidden}: {svg_preview_text}"
        );
    }
    assert!(svg_preview_text.contains("Vector Title"));
    assert_eq!(svg_preview["kind"], json!("document_text"));
    // Preview limited to one unit.
    let heading_units = run_json(
        &runtime,
        &[
            "content",
            "units",
            "--asset-id",
            &md,
            "--kind",
            "heading",
            "--json",
        ],
    );
    let heading_unit = heading_units["items"][0]["unit_id"].as_str().unwrap();
    let unit_preview = run_json(
        &runtime,
        &[
            "content",
            "preview",
            "--asset-id",
            &md,
            "--unit-id",
            heading_unit,
            "--json",
        ],
    );
    let blocks = unit_preview["blocks"].as_array().unwrap();
    assert_eq!(blocks.len(), 1);
    assert!(
        blocks[0]["text"]
            .as_str()
            .unwrap()
            .contains("Title Heading")
    );

    // search with format filters and locatable content hits.
    let search = run_json(
        &runtime,
        &[
            "search",
            "alpha",
            "--filters",
            "{\"format_id\":\"csv\"}",
            "--json",
        ],
    );
    assert_eq!(search["items"].as_array().unwrap().len(), 1);
    let card = &search["items"][0];
    assert_eq!(card["asset_id"], json!(csv));
    let locations = card["content_locations"].as_array().expect("locations");
    assert_eq!(locations.len(), 2);
    assert_eq!(locations[0]["locator"]["cell"], json!("B2"));
    assert_eq!(locations[1]["locator"]["cell"], json!("A4"));
    assert!(
        locations
            .iter()
            .all(|location| location["snippet"].as_str().unwrap().contains("alpha"))
    );
    let search_text = run_text(
        &runtime,
        &["search", "alpha", "--filters", "{\"format_id\":\"csv\"}"],
    );
    assert!(search_text.contains("content_location:"));
    assert!(search_text.contains("locator="));
    let srt_search = run_json(
        &runtime,
        &[
            "search",
            "alpha",
            "--filters",
            "{\"format_subtype\":\"srt\"}",
            "--json",
        ],
    );
    let srt_locations = srt_search["items"][0]["content_locations"]
        .as_array()
        .unwrap();
    let starts: Vec<i64> = srt_locations
        .iter()
        .map(|location| location["locator"]["start_ms"].as_i64().unwrap())
        .collect();
    assert_eq!(starts, vec![1000, 5000]);

    // Direct byte reading still works through Core content.read for non-images.
    let mut client = shiori_api::ApiClient::connect_admin(&runtime).expect("admin connect");
    let raw = client
        .content_read(&shiori_api::ContentReadParams {
            asset_id: md.clone(),
            version_id: None,
            file_role: None,
            ordinal: None,
            offset: Some(0),
            max_bytes: Some(12),
        })
        .expect("content.read");
    assert_eq!(raw.bytes_returned, 12);
    assert!(raw.truncated);
    assert_eq!(raw.mime, "text/markdown");

    stop_core(&runtime);
    let _ = root_id;
}

#[test]
fn cli_content_tool_missing_degrades_pdf_import_and_inspect() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let samples = tmp.path().join("samples");
    write_file(&samples, "bundle/doc.pdf", &build_pdf());
    write_file(
        &samples,
        "bundle/archive.zip",
        &build_zip("folder/note.txt", b"zip keyword inside archive"),
    );
    let manifest_path = tmp.path().join("manifest.json");
    fs::write(
        &manifest_path,
        serde_json::to_vec(&json!({
            "items": [
                { "source": "bundle/doc.pdf", "metadata": { "title": "PDF tool missing" } },
                { "source": "bundle/archive.zip", "metadata": { "title": "ZIP tool missing" } }
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    // Start Core with an empty PATH so external tools (pdftotext) are missing.
    let empty_path = tmp.path().join("empty-path");
    fs::create_dir_all(&empty_path).expect("empty path dir");
    let empty_path_text = empty_path.to_string_lossy().into_owned();
    let started = run_json_env(
        &runtime,
        &[
            "core",
            "start",
            "--library",
            library.to_str().unwrap(),
            "--json",
        ],
        &[("PATH", empty_path_text.as_str())],
    );
    assert_eq!(started["started"], json!(true));

    let root = run_json(
        &runtime,
        &["import-root", "add", samples.to_str().unwrap(), "--json"],
    );
    let root_id = root["root"]["root_id"].as_str().unwrap().to_string();
    let plan = run_json(
        &runtime,
        &[
            "import",
            "plan",
            "--root-id",
            &root_id,
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(plan["success_count"], json!(2), "plan: {plan}");
    assert_eq!(plan["failure_count"], json!(0), "plan: {plan}");
    let draft_id = plan["draft_id"].as_str().unwrap().to_string();
    let commit = run_json(
        &runtime,
        &[
            "import",
            "commit",
            "--draft-id",
            &draft_id,
            "--wait",
            "--json",
        ],
    );
    assert_eq!(commit["status"], json!("succeeded"), "commit: {commit}");
    let asset_id = commit["result"]["import_commit"]["items"][0]["asset_id"]
        .as_str()
        .unwrap()
        .to_string();
    let zip_asset_id = commit["result"]["import_commit"]["items"][1]["asset_id"]
        .as_str()
        .unwrap()
        .to_string();

    let formats = run_json(&runtime, &["content", "formats", "--json"]);
    let pdf_format = formats["formats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|format| format["format_id"] == json!("pdf"))
        .expect("pdf format");
    let pdf_tool = pdf_format["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["id"] == json!("pdftotext"))
        .expect("pdftotext entry");
    assert_eq!(pdf_tool["available"], json!(false));
    assert!(pdf_tool.get("version").is_none() || pdf_tool["version"].is_null());

    let inspect = run_json(
        &runtime,
        &[
            "content",
            "inspect",
            "--asset-id",
            &asset_id,
            "--include-units",
            "--json",
        ],
    );
    assert_eq!(inspect["profile"]["format_id"], json!("pdf"));
    assert_eq!(inspect["profile"]["parse_state"], json!("tool_missing"));
    assert_eq!(inspect["profile"]["preview_state"], json!("tool_missing"));
    assert_eq!(inspect["units_summary"]["total"], json!(0));
    assert!(
        inspect["profile"]["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| warning["code"] == json!("tool_missing"))
    );
    let inspect_text = run_text(
        &runtime,
        &[
            "content",
            "inspect",
            "--asset-id",
            &asset_id,
            "--include-units",
        ],
    );
    assert!(inspect_text.contains("parse_state: tool_missing"));
    assert!(inspect_text.contains("preview_state: tool_missing"));
    assert!(inspect_text.contains("tool_missing"));

    let unzip_format = formats["formats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|format| format["format_id"] == json!("zip"))
        .expect("zip format");
    let unzip_tool = unzip_format["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["id"] == json!("unzip"))
        .expect("unzip entry");
    assert_eq!(unzip_tool["available"], json!(false));

    let zip_inspect = run_json(
        &runtime,
        &[
            "content",
            "inspect",
            "--asset-id",
            &zip_asset_id,
            "--include-units",
            "--json",
        ],
    );
    assert_eq!(zip_inspect["profile"]["format_id"], json!("zip"));
    assert_eq!(zip_inspect["profile"]["parse_state"], json!("tool_missing"));
    assert_eq!(zip_inspect["units_summary"]["total"], json!(1));
    assert!(
        zip_inspect["units"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|unit| unit.get("text_preview").is_none() || unit["text_preview"].is_null())
    );
    let zip_preview = run_json(
        &runtime,
        &["content", "preview", "--asset-id", &zip_asset_id, "--json"],
    );
    assert_eq!(zip_preview["kind"], json!("archive_entries"));
    assert_eq!(zip_preview["entries"][0]["path"], json!("folder/note.txt"));
    assert_eq!(zip_preview["entries"][0]["directory"], json!(false));
    assert!(
        zip_preview["entries"][0].get("text").is_none()
            || zip_preview["entries"][0]["text"].is_null()
    );

    let preview = run_json(
        &runtime,
        &["content", "preview", "--asset-id", &asset_id, "--json"],
    );
    assert_eq!(preview["kind"], json!("document_text"));
    assert_eq!(preview["preview_state"], json!("tool_missing"));
    let empty_blocks = preview
        .get("blocks")
        .and_then(Value::as_array)
        .is_none_or(|blocks| blocks.is_empty());
    assert!(empty_blocks, "preview: {preview}");
    assert!(
        preview["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|warning| warning["code"] == json!("tool_missing"))
    );
    // Source bytes remain readable and exportable even when extraction is unavailable.
    let mut client = shiori_api::ApiClient::connect_admin(&runtime).expect("admin connect");
    let raw = client
        .content_read(&shiori_api::ContentReadParams {
            asset_id: asset_id.clone(),
            version_id: None,
            file_role: None,
            ordinal: None,
            offset: Some(0),
            max_bytes: None,
        })
        .expect("content.read pdf");
    assert_eq!(raw.mime, "application/pdf");
    assert_eq!(raw.total_size as usize, build_pdf().len());
    assert!(!raw.truncated);

    stop_core(&runtime);
}
