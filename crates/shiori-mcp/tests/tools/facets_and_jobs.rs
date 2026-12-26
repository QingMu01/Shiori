use super::support::*;
use super::*;

#[test]
fn list_facets_get_job_isolation_unknown_tools_and_validation() {
    let mut fixture = Fixture::setup();
    let session = issue_session(&mut fixture.admin, "facets-tool", CapabilityTier::ReadOnly);
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();

    let response = client.tools_call("list_facets", json!({}));
    let result = tool_ok(&response);
    let structured = &result["structuredContent"];
    let admin_facets = fixture
        .admin
        .facets_list(&FacetsListParams {
            filters: None,
            fields: None,
        })
        .expect("admin facets");
    assert_eq!(
        structured["fields"],
        serde_json::to_value(&admin_facets.fields).unwrap()
    );
    let fields = structured["fields"].as_array().unwrap();
    let by_name = |name: &str| -> &Value {
        fields
            .iter()
            .find(|field| field["name"] == json!(name))
            .expect("field")
    };
    assert_eq!(
        by_name("asset_class")["values"][0]["value"],
        json!("frame_sequence")
    );
    assert_eq!(by_name("asset_class")["values"][0]["count"], json!(3));
    assert_eq!(by_name("transparent")["values"][0]["value"], json!("true"));
    assert_eq!(by_name("transparent")["values"][0]["count"], json!(3));
    assert_eq!(by_name("playback_frame_count")["unknown_count"], json!(1));
    assert_eq!(by_name("fps")["unknown_count"], json!(1));
    let tag_values = by_name("tags")["values"].as_array().unwrap();
    let tag_alias = tag_values
        .iter()
        .find(|value| value["value"] == json!("灰白"))
        .expect("灰白 facet");
    assert!(
        tag_alias["aliases"]
            .as_array()
            .unwrap()
            .iter()
            .any(|alias| alias == "gray")
    );
    let facets_text = result["content"][0]["text"].as_str().unwrap();
    assert!(facets_text.contains("asset_class"));
    assert!(facets_text.contains("frame_sequence"));
    assert!(facets_text.contains("aliases:"));
    assert!(facets_text.contains("unknown_count=1"));

    let filtered = client.tools_call(
        "list_facets",
        json!({
            "filters": { "transparent": true },
            "fields": ["playback_frame_count", "loop"]
        }),
    );
    let filtered_result = tool_ok(&filtered);
    let filtered_fields = filtered_result["structuredContent"]["fields"]
        .as_array()
        .unwrap();
    assert_eq!(filtered_fields.len(), 2);
    assert_eq!(filtered_fields[0]["name"], json!("playback_frame_count"));
    assert_eq!(filtered_fields[0]["unknown_count"], json!(0));
    let playback_values = filtered_fields[0]["values"].as_array().unwrap();
    let value_of = |value: &str| -> u64 {
        playback_values
            .iter()
            .find(|entry| entry["value"] == json!(value))
            .map(|entry| entry["count"].as_u64().unwrap())
            .unwrap_or(0)
    };
    assert_eq!(value_of("7"), 2);
    assert_eq!(value_of("8"), 1);

    let unknown_field = client.tools_call("list_facets", json!({ "fields": ["color_space"] }));
    let error = assert_tool_error(&unknown_field, ErrorCode::InvalidRequest);
    assert!(
        error["details"]["field"]
            .as_str()
            .unwrap()
            .contains("fields"),
        "unexpected field detail: {error}"
    );
    assert_eq!(error["details"]["reason"], json!("invalid_value"));
    let unknown_arg = client.tools_call("list_facets", json!({ "bogus": true }));
    let error = assert_tool_error(&unknown_arg, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("bogus"));

    // get_job sees admin library-visible import job.
    let response = client.tools_call("get_job", json!({ "job_id": fixture.import_job_id }));
    let result = tool_ok(&response);
    let job = &result["structuredContent"];
    assert_eq!(job["job_id"], json!(fixture.import_job_id));
    assert_eq!(job["kind"], json!("import_commit"));
    assert_eq!(job["status"], json!("succeeded"));
    assert_eq!(job["library_visible"], json!(true));
    assert_eq!(job["owner"]["kind"], json!("admin"));
    let job_content = result["content"][0]["text"].as_str().unwrap();
    assert!(job_content.contains(&fixture.import_job_id));
    assert!(job_content.contains("succeeded"));
    assert!(job_content.contains(&fixture.a.asset_id));

    // A job created by another session is invisible (generic not_found).
    let worker_session = issue_session(
        &mut fixture.admin,
        "job-owner",
        CapabilityTier::FullContentWrite,
    );
    let mut worker_client =
        ApiClient::connect_data(&fixture.runtime, &worker_session.token).expect("data");
    let manifest = ImportManifest {
        items: vec![ImportManifestItem {
            source: "d/upward_burst.png".to_string(),
            metadata: Some(MetadataFields {
                title: Some("隔离样本".to_string()),
                ..MetadataFields::default()
            }),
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
    let plan = worker_client
        .assets_import_plan(
            &shiori_api::ImportPlanParams {
                root_id: Some(fixture.root_id.clone()),
                upload_id: None,
                manifest,
                preview_options: None,
            },
            None,
        )
        .expect("worker plan");
    let commit = worker_client
        .assets_import_commit(
            &shiori_api::ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("worker commit");
    let worker_job = wait_job(&mut worker_client, &commit.job_id);
    assert_eq!(worker_job.status, shiori_api::JobStatus::Succeeded);
    let hidden_job_id = commit.job_id.clone();
    let hidden_response = client.tools_call("get_job", json!({ "job_id": hidden_job_id }));
    let hidden_error = assert_tool_error(&hidden_response, ErrorCode::NotFound);
    assert_eq!(hidden_error["message"], json!("resource not found"));
    assert_eq!(hidden_error["details"], json!({}));
    let nonexistent_job = client.tools_call(
        "get_job",
        json!({ "job_id": "018f4c2a-0000-7000-8000-000000000099" }),
    );
    let nonexistent_result = tool_err(&nonexistent_job);
    let nonexistent_error = &nonexistent_result["structuredContent"]["error"];
    assert_eq!(nonexistent_error, &hidden_error);
    let missing_job = client.tools_call("get_job", json!({}));
    let error = assert_tool_error(&missing_job, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("job_id"));
    let extra_job = client.tools_call(
        "get_job",
        json!({ "job_id": fixture.import_job_id, "extra": true }),
    );
    let error = assert_tool_error(&extra_job, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("extra"));

    // Unknown/unmapped tools never call Core.
    for tool in ["export_asset", "totally_unknown"] {
        let response = client.tools_call(tool, json!({}));
        let error = assert_tool_error(&response, ErrorCode::InvalidRequest);
        assert_eq!(error["details"]["reason"], json!("unknown_tool"));
        assert_eq!(error["details"]["tool"], json!(tool));
    }

    // Argument schema validation errors point at the field and do not call Core.
    let extra = client.tools_call("search_assets", json!({ "bogus": true }));
    let error = assert_tool_error(&extra, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("bogus"));
    let limit = client.tools_call("search_assets", json!({ "limit": 51 }));
    let error = assert_tool_error(&limit, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("limit"));
    let null_query = client.tools_call("search_assets", json!({ "query": null }));
    let error = assert_tool_error(&null_query, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("query"));
    let filter_unknown = client.tools_call(
        "search_assets",
        json!({ "filters": { "transparency": true } }),
    );
    let error = assert_tool_error(&filter_unknown, ErrorCode::InvalidRequest);
    assert!(
        error["details"]["field"]
            .as_str()
            .unwrap()
            .contains("transparency")
    );
    let preview_kind =
        client.tools_call("search_assets", json!({ "preview": { "kind": "frame" } }));
    let error = assert_tool_error(&preview_kind, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("preview.kind"));
    let preview_columns = client.tools_call(
        "search_assets",
        json!({ "preview": { "kind": "filmstrip", "columns": 2 } }),
    );
    let error = assert_tool_error(&preview_columns, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["field"], json!("columns"));

    // Session created job is visible to its owner (through Core API), not others.
    let own_job = worker_client
        .jobs_get(&shiori_api::GetJobParams {
            job_id: hidden_job_id.clone(),
        })
        .expect("owner sees own job");
    assert_eq!(own_job.job_id, hidden_job_id);

    // Revoke: all mapped tools return unauthenticated tool errors.
    fixture
        .admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: session.session.session_id.clone(),
            },
            None,
        )
        .expect("revoke");
    let revoked_search = client.tools_call("search_assets", target_search_args(None));
    let error = assert_tool_error(&revoked_search, ErrorCode::Unauthenticated);
    assert_eq!(error["details"]["reason"], json!("session_revoked"));
    let revoked_facets = client.tools_call("list_facets", json!({}));
    let error = assert_tool_error(&revoked_facets, ErrorCode::Unauthenticated);
    assert_eq!(error["details"]["reason"], json!("session_revoked"));
    let revoked_job = client.tools_call("get_job", json!({ "job_id": fixture.import_job_id }));
    let error = assert_tool_error(&revoked_job, ErrorCode::Unauthenticated);
    assert_eq!(error["details"]["reason"], json!("session_revoked"));

    drop(client);
    fixture.stop();
}
