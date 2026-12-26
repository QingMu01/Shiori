use super::support::*;
use super::*;

#[test]
fn detect_and_previews_capability_for_non_frame_and_atlas() {
    let mut ws = Workspace::start();
    write_atlas_fixtures(&ws);
    ws.write("docs/info.md", b"# heading\n\nplain document text\n");
    let root_id = ws.add_root();
    let atlas_detect = ws
        .admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id.clone()),
            upload_id: None,
            source: "atlas/aseprite.json".to_string(),
        })
        .expect("detect atlas");
    assert_eq!(atlas_detect.candidates.len(), 1, "{atlas_detect:?}");
    assert_eq!(
        atlas_detect.candidates[0].source_kind,
        FrameStructureCandidateSource::AtlasDescription
    );
    assert_eq!(
        atlas_detect.candidates[0].frame_structure.mode,
        FrameStructureMode::Explicit
    );
    let doc_detect = expect_api_error(ws.admin.assets_frame_structure_detect(
        &DetectFrameStructureParams {
            root_id: Some(root_id.clone()),
            upload_id: None,
            source: "docs/info.md".to_string(),
        },
    ));
    assert_eq!(doc_detect.code, ErrorCode::UnsupportedType);
    assert_eq!(
        doc_detect.details["reason"],
        json!("unsupported_asset_class")
    );
    assert!(doc_detect.details.contains_key("capability"));
    // Import the document and check previews.get capability error + content.preview.
    let plan = ws.plan(vec![item("docs/info.md")]);
    assert_eq!(plan.success_count, 1);
    let job = ws.commit_plan(&plan);
    let JobResult::ImportCommit(commit) = job.result.expect("result") else {
        panic!("expected import commit");
    };
    let asset_id = commit.items[0].asset_id.clone().unwrap();
    let preview_error = expect_api_error(ws.admin.previews_get(&PreviewsGetParams {
        asset_id: asset_id.clone(),
        version_id: None,
        kind: PreviewKind::Frame,
        sequence: None,
        frame_key: None,
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(preview_error.code, ErrorCode::UnsupportedType);
    assert_eq!(
        preview_error.details["reason"],
        json!("unsupported_asset_class")
    );
    assert_eq!(
        preview_error.details["preview_method"],
        json!("content.preview")
    );
    assert!(preview_error.details.contains_key("capability"));
    let content_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id,
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("content preview document");
    assert_eq!(content_preview.kind, ContentPreviewKind::DocumentText);
    assert!(!content_preview.blocks.is_empty());
    ws.stop();
}

#[test]
fn content_preview_title_access_table_budget_subtitles_and_unicode_search() {
    let mut ws = Workspace::start();
    ws.write("docs/secret.txt", b"alpha document body\n");
    ws.write("docs/table.csv", b"ab,cdef\ngh,i\n");
    ws.write(
        "docs/subs.srt",
        b"1\n00:00:01,000 --> 00:00:02,000\nalpha first cue\n\n2\n00:00:05,000 --> 00:00:06,500\nalpha second cue\n",
    );
    ws.write("blob/opaque.bin", &[0u8, 159, 146, 150, 0, 255, 1, 2, 3, 4]);
    let mut unicode_text = "K".repeat(120);
    unicode_text.push_str(&"İ".repeat(60));
    unicode_text.push_str("多字节中文关键词目标");
    unicode_text.push_str(&"尾".repeat(200));
    ws.write("docs/unicode.txt", unicode_text.as_bytes());

    let plan = ws.plan(vec![
        item_with_title("docs/secret.txt", "Secret Title"),
        item_with_title("docs/table.csv", "Table Title"),
        item_with_title("docs/subs.srt", "Subs Title"),
        item_with_title("blob/opaque.bin", "Opaque Title"),
        item("docs/unicode.txt"),
    ]);
    assert_eq!(plan.success_count, 5, "plan: {plan:?}");
    let job = ws.commit_plan(&plan);
    assert_eq!(job.status, JobStatus::Succeeded, "job: {job:?}");
    let JobResult::ImportCommit(commit) = job.result.expect("result") else {
        panic!("expected import commit");
    };
    let ids: Vec<String> = commit
        .items
        .iter()
        .map(|item| item.asset_id.clone().expect("asset id"))
        .collect();

    let admin_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: ids[0].clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("admin preview");
    assert_eq!(admin_preview.title.as_deref(), Some("Secret Title"));
    assert_eq!(admin_preview.kind, ContentPreviewKind::DocumentText);

    // Table preview honors max_chars and keeps legal row/cell structure.
    let table_budget = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: ids[1].clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: Some(5),
            limit: None,
            ..Default::default()
        })
        .expect("table budget preview");
    assert_eq!(table_budget.kind, ContentPreviewKind::Table);
    assert!(table_budget.truncated);
    assert!(table_budget.sheets[0].truncated);
    assert_eq!(
        table_budget.sheets[0].rows,
        vec![
            vec!["ab".to_string(), "cde".to_string()],
            vec![String::new(), String::new()]
        ]
    );
    let chars_used: usize = table_budget.sheets[0]
        .rows
        .iter()
        .flat_map(|row| row.iter())
        .map(|cell| cell.chars().count())
        .sum();
    assert_eq!(chars_used, 5);
    let table_full = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: ids[1].clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("table full preview");
    assert!(!table_full.truncated);
    assert_eq!(
        table_full.sheets[0].rows,
        vec![
            vec!["ab".to_string(), "cdef".to_string()],
            vec!["gh".to_string(), "i".to_string()]
        ]
    );

    let subs_time = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: ids[2].clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: Some(1500),
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("subs time preview");
    assert_eq!(subs_time.cues.len(), 1);
    assert!(!subs_time.truncated);
    let subs_limit = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: ids[2].clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: Some(1),
            ..Default::default()
        })
        .expect("subs limit preview");
    assert_eq!(subs_limit.cues.len(), 1);
    assert!(subs_limit.truncated);

    // Unicode case folding must not misalign snippet slicing.
    let unicode_search = ws
        .admin
        .assets_search(&SearchParams {
            query: Some("关键词目标".to_string()),
            filters: SearchFilters {
                format_id: Some("plain_text".to_string()),
                ..SearchFilters::default()
            },
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("unicode search");
    let unicode_item = unicode_search
        .items
        .iter()
        .find(|item| item.asset_id == ids[4])
        .expect("unicode item");
    let locations = unicode_item
        .content_locations
        .as_ref()
        .expect("unicode locations");
    assert!(
        locations
            .iter()
            .any(|location| location.snippet.contains("关键词目标")),
        "{locations:?}"
    );

    // Field-level deny hides title in every preview branch, including unsupported.
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "preview-agent".to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::All,
                asset_ids: None,
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            Some("preview-allow"),
        )
        .expect("allow rule");
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "preview-agent".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::All,
                asset_ids: None,
                placement_prefix: None,
                field_scope: AccessFieldScope::Names,
                fields: Some(vec!["title".to_string()]),
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            Some("preview-deny-title"),
        )
        .expect("deny rule");
    let opened = ApiClient::open_session(
        &ws.runtime,
        &OpenSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "preview-agent".to_string(),
                display_name: None,
            },
            adapter: "test".to_string(),
            client_name: None,
        },
    )
    .expect("open ai session");
    let mut ai = ApiClient::connect_data(&ws.runtime, opened.token).expect("connect ai");
    let ai_doc = ai
        .content_preview(&ContentPreviewParams {
            asset_id: ids[0].clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("ai document preview");
    assert_eq!(ai_doc.title, None);
    assert_eq!(ai_doc.kind, ContentPreviewKind::DocumentText);
    assert!(!ai_doc.blocks.is_empty());
    let ai_table = ai
        .content_preview(&ContentPreviewParams {
            asset_id: ids[1].clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("ai table preview");
    assert_eq!(ai_table.title, None);
    assert!(!ai_table.sheets[0].rows.is_empty());
    let ai_opaque = ai
        .content_preview(&ContentPreviewParams {
            asset_id: ids[3].clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("ai opaque preview");
    assert_eq!(ai_opaque.kind, ContentPreviewKind::Unsupported);
    assert_eq!(ai_opaque.title, None);
    ws.stop();
}

#[test]
fn ragged_csv_preview_only_materializes_the_visible_rows() {
    let mut ws = Workspace::start();
    let mut csv = String::new();
    csv.push('a');
    for _ in 1..MAX_TABLE_COLUMNS {
        csv.push(',');
    }
    csv.push('\n');
    for _ in 0..40_000 {
        csv.push_str(",\n");
    }
    ws.write("limits/ragged.csv", csv.as_bytes());
    let plan = ws.plan(vec![item("limits/ragged.csv")]);
    assert_eq!(plan.success_count, 1, "plan: {plan:?}");
    let job = ws.commit_plan(&plan);
    assert_eq!(job.status, JobStatus::Succeeded, "job: {job:?}");
    let JobResult::ImportCommit(commit) = job.result.expect("result") else {
        panic!("expected import commit");
    };
    let asset_id = commit.items[0].asset_id.clone().unwrap();
    let preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id,
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: Some(64),
            limit: Some(2),
            kind: None,
            selector: None,
        })
        .expect("ragged preview");
    assert_eq!(preview.kind, ContentPreviewKind::Table);
    assert!(preview.truncated);
    let sheet = preview.sheets.first().expect("table sheet");
    assert_eq!(sheet.rows.len(), 2);
    assert_eq!(sheet.columns as usize, MAX_TABLE_COLUMNS);
    assert_eq!(sheet.rows[0][0], "a");
    ws.stop();
}
