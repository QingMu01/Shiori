use super::support::*;
use super::*;

#[test]
fn pdf_zip_opaque_formats_limits_and_tool_missing() {
    let mut ws = Workspace::start();
    ws.write("bundle/doc.pdf", &build_pdf());
    ws.write(
        "bundle/encrypted.pdf",
        b"%PDF-1.4\n1 0 obj << /Encrypt 2 0 R >> endobj\n%%EOF\n",
    );
    ws.write("bundle/old.pdf", b"%PDF-1.2\n%%EOF\n");
    ws.write(
        "bundle/archive.zip",
        &build_zip(&[
            ZipEntrySpec::file("folder/note.txt", b"zip keyword inside archive"),
            ZipEntrySpec::file("image.bin", &[0, 1, 2, 3, 4]),
        ]),
    );
    let mut traversal = ZipEntrySpec::file("../escape.txt", b"x");
    traversal.name = "../escape.txt";
    ws.write("bundle/traversal.zip", &build_zip(&[traversal]));
    let mut symlink = ZipEntrySpec::file("link", b"target");
    symlink.version_made_by = (3u16 << 8) | 20;
    symlink.external_attrs = 0o120777 << 16;
    ws.write("bundle/symlink.zip", &build_zip(&[symlink]));
    let mut encrypted = ZipEntrySpec::file("secret.txt", b"data");
    encrypted.flags = 1;
    ws.write("bundle/encrypted.zip", &build_zip(&[encrypted]));
    ws.write(
        "bundle/nested.zip",
        &build_zip(&[ZipEntrySpec::file("inner.zip", b"PK\x03\x04nested")]),
    );
    let mut bomb = ZipEntrySpec::file("huge.txt", b"small");
    bomb.method = 8;
    bomb.compressed_size = Some(10);
    bomb.uncompressed_size = Some(100_000);
    ws.write("bundle/bomb.zip", &build_zip(&[bomb]));
    ws.write("bundle/corrupt.zip", b"PK\x03\x04not really a zip");
    ws.write(
        "bundle/unknown.bin",
        &[0u8, 159, 146, 150, 0, 255, 1, 2, 3, 4],
    );

    let plan = ws.plan(vec![
        item("bundle/doc.pdf"),
        item("bundle/encrypted.pdf"),
        item("bundle/old.pdf"),
        item("bundle/archive.zip"),
        item("bundle/traversal.zip"),
        item("bundle/symlink.zip"),
        item("bundle/encrypted.zip"),
        item("bundle/nested.zip"),
        item("bundle/bomb.zip"),
        item("bundle/corrupt.zip"),
        item("bundle/unknown.bin"),
    ]);
    assert_eq!(plan.success_count, 3, "plan: {plan:?}");
    assert_eq!(plan.failure_count, 8);
    let failure_reason = |index: usize| -> String {
        plan.items[index].error.as_ref().unwrap().details["reason"]
            .as_str()
            .unwrap_or("")
            .to_string()
    };
    assert_eq!(failure_reason(1), "encrypted_pdf");
    assert_eq!(
        plan.items[2].error.as_ref().unwrap().code,
        ErrorCode::UnsupportedType
    );
    assert_eq!(failure_reason(2), "unsupported_format_version");
    assert_eq!(failure_reason(4), "zip_path_traversal");
    assert_eq!(failure_reason(5), "zip_unsafe_entry");
    assert_eq!(failure_reason(6), "encrypted_zip");
    assert_eq!(failure_reason(7), "nested_archive");
    assert_eq!(
        plan.items[8].error.as_ref().unwrap().details["reason"],
        json!("content_limit_exceeded")
    );
    assert_eq!(failure_reason(9), "invalid_zip");
    let job = ws.commit_plan(&plan);
    assert_eq!(job.status, JobStatus::Partial, "job: {job:?}");
    let JobResult::ImportCommit(commit) = job.result.expect("result") else {
        panic!("expected import commit");
    };
    let ok_ids: Vec<(String, String)> = commit
        .items
        .iter()
        .filter_map(|item| {
            if item.ok {
                Some((item.asset_id.clone()?, item.version_id.clone()?))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(ok_ids.len(), 3);
    // PDF (or tool_missing when pdftotext is not installed).
    let pdf_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: ok_ids[0].0.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect pdf");
    if require_tool_or_skip("pdftotext", "phase5_1 pdf content") {
        assert_eq!(pdf_inspect.profile.parse_state, ContentParseState::Parsed);
        assert_eq!(pdf_inspect.profile.format_id, "pdf");
        assert_eq!(pdf_inspect.units_summary.total, 2);
        let units = pdf_inspect.units.as_ref().unwrap();
        assert_eq!(units.items[0].locator["page"], json!(1));
        assert_eq!(units.items[1].locator["page"], json!(2));
        let pdf_search = ws
            .admin
            .assets_search(&SearchParams {
                query: Some("SharedTerm".to_string()),
                filters: SearchFilters {
                    format_id: Some("pdf".to_string()),
                    ..SearchFilters::default()
                },
                limit: None,
                cursor: None,
                preview: None,
                result_level: None,
            })
            .expect("pdf search");
        assert_eq!(pdf_search.items.len(), 1, "pdf search: {pdf_search:?}");
        let locations = pdf_search.items[0].content_locations.as_ref().unwrap();
        assert_eq!(locations.len(), 2);
        assert_eq!(locations[0].locator["page"], json!(1));
        assert_eq!(locations[1].locator["page"], json!(2));
    } else {
        assert_eq!(
            pdf_inspect.profile.parse_state,
            ContentParseState::ToolMissing
        );
        assert_eq!(
            pdf_inspect.profile.preview_state,
            ContentPreviewState::ToolMissing
        );
        assert_eq!(pdf_inspect.units_summary.total, 0);
        assert!(
            pdf_inspect
                .profile
                .warnings
                .iter()
                .any(|w| w.code == "tool_missing")
        );
    }
    // ZIP entries and text units (or tool_missing with entry listing intact).
    let zip_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: ok_ids[1].0.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect zip");
    assert_eq!(zip_inspect.profile.format_id, "zip");
    assert_eq!(zip_inspect.units_summary.total, 2);
    if require_tool_or_skip("unzip", "phase5_1 zip content") {
        assert_eq!(zip_inspect.profile.parse_state, ContentParseState::Parsed);
        let units = zip_inspect.units.as_ref().unwrap();
        assert_eq!(
            units.items[0].text_preview.as_deref(),
            Some("zip keyword inside archive")
        );
        let zip_search = ws
            .admin
            .assets_search(&SearchParams {
                query: Some("keyword".to_string()),
                filters: SearchFilters {
                    format_id: Some("zip".to_string()),
                    ..SearchFilters::default()
                },
                limit: None,
                cursor: None,
                preview: None,
                result_level: None,
            })
            .expect("zip search");
        assert_eq!(zip_search.items.len(), 1, "zip search: {zip_search:?}");
        let locations = zip_search.items[0].content_locations.as_ref().unwrap();
        assert_eq!(locations.len(), 1);
        assert_eq!(locations[0].locator["path"], json!("folder/note.txt"));
    } else {
        assert_eq!(
            zip_inspect.profile.parse_state,
            ContentParseState::ToolMissing
        );
        assert!(
            zip_inspect
                .units
                .as_ref()
                .unwrap()
                .items
                .iter()
                .all(|unit| unit.text_preview.is_none())
        );
    }
    let zip_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: ok_ids[1].0.clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("zip preview");
    assert_eq!(zip_preview.kind, ContentPreviewKind::ArchiveEntries);
    assert_eq!(zip_preview.entries.len(), 2);
    assert_eq!(zip_preview.entries[0].path, "folder/note.txt");
    assert!(!zip_preview.entries[1].directory);
    // Opaque unknown format: stored, capability info, raw read and package export.
    let opaque = ws.get_asset(&ok_ids[2].0);
    assert_eq!(opaque.asset_class, AssetClass::Opaque);
    let opaque_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: ok_ids[2].0.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect opaque");
    assert_eq!(
        opaque_inspect.profile.parse_state,
        ContentParseState::Unsupported
    );
    assert!(!opaque_inspect.capability.supported);
    assert!(!opaque_inspect.capability.message.is_empty());
    let opaque_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: ok_ids[2].0.clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("opaque preview");
    assert_eq!(opaque_preview.kind, ContentPreviewKind::Unsupported);
    let raw = ws
        .admin
        .content_read(&ContentReadParams {
            asset_id: ok_ids[2].0.clone(),
            version_id: None,
            file_role: None,
            ordinal: None,
            offset: None,
            max_bytes: None,
        })
        .expect("content read opaque");
    assert_eq!(raw.mime, "application/octet-stream");
    let target = ws._tmp.path().join("export-opaque");
    fs::create_dir_all(&target).unwrap();
    let submit = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: target.to_string_lossy().into_owned(),
                relative_dir: None,
                spec: Some(ExportSpec {
                    mode: Some(ExportMode::SourceFiles),
                    format: None,
                    selection: None,
                    timed: None,
                }),
                items: vec![ExportItemRequest {
                    asset_id: ok_ids[2].0.clone(),
                    version_id: None,
                }],
            },
            Some("export-opaque"),
        )
        .expect("export opaque");
    let export_job = ws.wait_job(&submit.job_id);
    assert_eq!(
        export_job.status,
        JobStatus::Succeeded,
        "export: {export_job:?}"
    );
    let exported = target.join(submit.target_path.rsplit('/').next().unwrap());
    let exported_dir = target.join(format!("shiori-export-{}", submit.delivery_id));
    let _ = exported;
    let exported_root = if exported_dir.exists() {
        exported_dir
    } else {
        PathBuf::from(&submit.target_path)
    };
    let delivery = ws
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .expect("opaque delivery");
    let manifest: Value =
        serde_json::from_str(&delivery.manifest_json.expect("opaque manifest")).unwrap();
    assert_eq!(
        manifest["items"][0]["source"]["asset_class"],
        json!("opaque")
    );
    assert_eq!(
        fs::read(exported_root.join("items/0000/source/bundle/unknown.bin")).unwrap(),
        [0u8, 159, 146, 150, 0, 255, 1, 2, 3, 4]
    );
    // save_as refuses non-frame assets with explicit capability details.
    let save_error = expect_api_error(ws.admin.assets_save_as(
        &SaveAsParams {
            asset_id: ok_ids[2].0.clone(),
            version_id: None,
            selection: None,
            placement: None,
            metadata: None,
            delivery_id: None,
            delivery_item_index: None,
        },
        Some("save-as-doc"),
    ));
    assert_eq!(save_error.code, ErrorCode::UnsupportedType);
    assert_eq!(
        save_error.details["reason"],
        json!("unsupported_asset_class")
    );
    assert!(save_error.details.contains_key("capability"));
    // frames-mode export refuses non-frame assets as well.
    let frames_error = expect_api_error(ws.admin.assets_export(
        &ExportParams {
            target_dir: target.to_string_lossy().into_owned(),
            relative_dir: Some("frames-target".to_string()),
            spec: Some(ExportSpec {
                mode: Some(ExportMode::Frames),
                format: None,
                selection: None,
                timed: None,
            }),
            items: vec![ExportItemRequest {
                asset_id: ok_ids[2].0.clone(),
                version_id: None,
            }],
        },
        Some("export-frames-doc"),
    ));
    assert_eq!(frames_error.code, ErrorCode::UnsupportedType);
    ws.stop();

    assert_tool_missing_pdf_zip_degrade();
}

fn assert_tool_missing_pdf_zip_degrade() {
    // Tool-missing workspace: PDF and ZIP remain readable/exportable and report tool_missing.
    let mut missing = Workspace::start_env(&[("PATH", "/nonexistent-shiori-tools")]);
    missing.write("doc.pdf", &build_pdf());
    missing.write(
        "archive.zip",
        &build_zip(&[ZipEntrySpec::file("note.txt", b"tool missing keyword")]),
    );
    let plan = missing.plan(vec![item("doc.pdf"), item("archive.zip")]);
    assert_eq!(plan.success_count, 2, "tool-missing plan: {plan:?}");
    let job = missing.commit_plan(&plan);
    assert_eq!(
        job.status,
        JobStatus::Succeeded,
        "tool-missing job: {job:?}"
    );
    let JobResult::ImportCommit(commit) = job.result.expect("result") else {
        panic!("expected import commit");
    };
    let pdf_id = commit.items[0].asset_id.clone().unwrap();
    let zip_id = commit.items[1].asset_id.clone().unwrap();
    let pdf_inspect = missing
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: pdf_id.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("tool-missing pdf inspect");
    assert_eq!(
        pdf_inspect.profile.parse_state,
        ContentParseState::ToolMissing
    );
    assert_eq!(
        pdf_inspect.profile.preview_state,
        ContentPreviewState::ToolMissing
    );
    assert!(pdf_inspect.units_summary.total == 0);
    let pdf_preview = missing
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: pdf_id.clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("tool-missing pdf preview");
    assert_eq!(pdf_preview.kind, ContentPreviewKind::DocumentText);
    assert!(pdf_preview.blocks.is_empty());
    assert!(
        pdf_preview
            .warnings
            .iter()
            .any(|w| w.code == "tool_missing")
    );
    let zip_inspect = missing
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: zip_id.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("tool-missing zip inspect");
    assert_eq!(
        zip_inspect.profile.parse_state,
        ContentParseState::ToolMissing
    );
    assert_eq!(zip_inspect.units_summary.total, 1);
    let formats = missing.admin.content_formats().expect("formats missing");
    let pdf_format = formats
        .formats
        .iter()
        .find(|format| format.format_id == "pdf")
        .unwrap();
    assert!(
        pdf_format
            .tools
            .iter()
            .any(|tool| !tool.available && tool.required)
    );
    let raw = missing
        .admin
        .content_read(&ContentReadParams {
            asset_id: pdf_id,
            version_id: None,
            file_role: None,
            ordinal: None,
            offset: None,
            max_bytes: None,
        })
        .expect("raw read pdf");
    assert_eq!(raw.mime, "application/pdf");
    let target = missing._tmp.path().join("tool-export");
    fs::create_dir_all(&target).unwrap();
    let submit = missing
        .admin
        .assets_export(
            &ExportParams {
                target_dir: target.to_string_lossy().into_owned(),
                relative_dir: Some("out".to_string()),
                spec: Some(ExportSpec {
                    mode: Some(ExportMode::SourceFiles),
                    format: None,
                    selection: None,
                    timed: None,
                }),
                items: vec![ExportItemRequest {
                    asset_id: zip_id,
                    version_id: None,
                }],
            },
            Some("tool-export"),
        )
        .expect("tool export");
    let export_job = missing.wait_job(&submit.job_id);
    assert_eq!(export_job.status, JobStatus::Succeeded, "{export_job:?}");
    assert_eq!(
        fs::read(target.join("out/items/0000/source/archive.zip")).unwrap(),
        build_zip(&[ZipEntrySpec::file("note.txt", b"tool missing keyword")])
    );
    let delivery = missing
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .expect("zip delivery");
    let manifest: Value =
        serde_json::from_str(&delivery.manifest_json.expect("zip manifest")).unwrap();
    assert_eq!(
        manifest["items"][0]["source"]["asset_class"],
        json!("bundle")
    );
    missing.stop();
}

// ---------------------------------------------------------------------------
// Schema v18 migration, backup/restore validation, content rebuild & index
// ---------------------------------------------------------------------------

#[test]
fn zip_rejects_unsafe_entries_and_cleans_staged_archive() {
    let mut ws = Workspace::start();
    ws.write(
        "bundle/glob.zip",
        &build_zip(&[ZipEntrySpec::file("*.txt", b"x")]),
    );
    ws.write(
        "bundle/query.zip",
        &build_zip(&[ZipEntrySpec::file("a?b.txt", b"x")]),
    );
    ws.write(
        "bundle/bracket.zip",
        &build_zip(&[ZipEntrySpec::file("a[0].txt", b"x")]),
    );
    ws.write(
        "bundle/dash.zip",
        &build_zip(&[ZipEntrySpec::file("-rf.txt", b"x")]),
    );
    let control_name = "bad\u{7}.txt";
    ws.write(
        "bundle/control.zip",
        &build_zip(&[ZipEntrySpec::file(control_name, b"x")]),
    );
    ws.write(
        "bundle/absolute.zip",
        &build_zip(&[ZipEntrySpec::file("/abs.txt", b"x")]),
    );
    let plan = ws.plan(vec![
        item("bundle/glob.zip"),
        item("bundle/query.zip"),
        item("bundle/bracket.zip"),
        item("bundle/dash.zip"),
        item("bundle/control.zip"),
        item("bundle/absolute.zip"),
    ]);
    assert_eq!(plan.success_count, 0, "plan: {plan:?}");
    assert_eq!(plan.failure_count, 6);
    for (index, item) in plan.items.iter().enumerate().take(5) {
        let error = item.error.as_ref().expect("error");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(
            error.details["reason"],
            json!("zip_unsafe_entry"),
            "index {index}: {item:?}"
        );
    }
    let absolute_error = plan.items[5].error.as_ref().expect("error");
    assert_eq!(
        absolute_error.details["reason"],
        json!("zip_path_traversal")
    );
    if require_tool_or_skip("unzip", "phase5_1 zip content") {
        let mut bad_size = ZipEntrySpec::file("bad.txt", b"short");
        bad_size.uncompressed_size = Some(500);
        ws.write("bundle/bad-size.zip", &build_zip(&[bad_size]));
        let bad_plan = ws.plan(vec![item("bundle/bad-size.zip")]);
        assert_eq!(bad_plan.failure_count, 1, "plan: {bad_plan:?}");
        let error = bad_plan.items[0].error.as_ref().expect("error");
        assert_eq!(error.details["reason"], json!("invalid_zip"));
        let temp_dir = ws.library.join("tmp").join("content");
        if let Ok(entries) = fs::read_dir(&temp_dir) {
            let leftovers: Vec<String> = entries
                .filter_map(Result::ok)
                .filter_map(|entry| entry.file_name().into_string().ok())
                .filter(|name| name.ends_with(".zip"))
                .collect();
            assert!(
                leftovers.is_empty(),
                "staged ZIP left behind: {leftovers:?}"
            );
        }
    }
    ws.stop();
}

#[test]
fn content_budgets_reject_incrementally() {
    let mut ws = Workspace::start();
    let columns = vec!["a"; MAX_TABLE_COLUMNS + 1].join(",");
    ws.write("limits/columns.csv", format!("{columns}\n").as_bytes());
    let mut cells = String::new();
    for _ in 0..1000 {
        cells.push_str(&",".repeat(100));
        cells.push('\n');
    }
    ws.write("limits/cells.csv", cells.as_bytes());
    let mut cues = String::new();
    for index in 1..=(MAX_CONTENT_UNITS + 1) {
        cues.push_str(&format!("{index}\n00:00:01,000 --> 00:00:02,000\nx\n\n"));
    }
    ws.write("limits/cues.srt", cues.as_bytes());
    let plan = ws.plan(vec![
        item("limits/columns.csv"),
        item("limits/cells.csv"),
        item("limits/cues.srt"),
    ]);
    assert_eq!(plan.success_count, 0, "plan: {plan:?}");
    assert_eq!(plan.failure_count, 3);
    let expectations = [
        ("table_columns", 0),
        ("table_cells", 1),
        ("content_units", 2),
    ];
    for (limit, index) in expectations {
        let error = plan.items[index].error.as_ref().expect("error");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.details["reason"], json!("content_limit_exceeded"));
        assert_eq!(error.details["limit"], json!(limit));
    }
    ws.stop();
}
