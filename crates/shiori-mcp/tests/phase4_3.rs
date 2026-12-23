//! Phase 4.3 MCP tests: rights reads, search/facet rights filters and the
//! 20-tool surface (updated to 21 in phase 5.1) across stdio and loopback HTTP.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use common::{Fixture, McpClient, clear_mcp_env, issue_session, sibling_bin};
use serde_json::{Value, json};
use shiori_api::{
    AccessCollectionScope, AccessEffect, AccessFieldScope, AccessResourceScope,
    AccessRuleSetParams, AdminRightsReviseParams, CapabilityTier, ErrorCode, PrincipalKind,
    RightsFieldUpdate,
};

const TEST_CLOCK: &str = "2026-12-23T12:00:00Z";

fn fixed_clock() -> Fixture {
    Fixture::setup_with_env(&[("SHIORI_TEST_CLOCK_RFC3339", TEST_CLOCK)])
}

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

fn tool_names(client: &mut McpClient) -> Vec<String> {
    let listed = client.request("tools/list", json!({}));
    assert!(listed["error"].is_null(), "tools/list failed: {listed}");
    listed["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name").to_string())
        .collect()
}

fn rights_update(known: bool, value: Option<&str>) -> RightsFieldUpdate {
    RightsFieldUpdate {
        known,
        value: value.map(str::to_string),
    }
}

fn revise_rights(
    admin: &mut shiori_api::ApiClient,
    asset_id: &str,
    expected_revision: u64,
    updates: &[(&str, RightsFieldUpdate)],
) {
    let mut map = BTreeMap::new();
    for (field, update) in updates {
        map.insert((*field).to_string(), update.clone());
    }
    admin
        .admin_rights_revise(
            &AdminRightsReviseParams {
                asset_id: asset_id.to_string(),
                expected_revision,
                updates: map,
                reason: Some("phase4_3 test".to_string()),
            },
            None,
        )
        .expect("revise rights");
}

fn allow_rule(
    admin: &mut shiori_api::ApiClient,
    principal_id: &str,
    asset_ids: &[&str],
    fields: &[&str],
) {
    admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: principal_id.to_string(),
                effect: AccessEffect::Allow,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(asset_ids.iter().map(|item| (*item).to_string()).collect()),
                placement_prefix: None,
                field_scope: AccessFieldScope::Names,
                fields: Some(fields.iter().map(|item| (*item).to_string()).collect()),
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("access rule set");
}

struct SimpleHttp {
    child: Child,
    addr: SocketAddr,
    token: String,
    finished: bool,
}

impl SimpleHttp {
    fn start(runtime: &Path, token: &str, tmp: &Path) -> Self {
        let ready = tmp.join("phase4_3-http-ready.json");
        let stdout_path = tmp.join("phase4_3-http.stdout");
        let stderr_path = tmp.join("phase4_3-http.stderr");
        let _ = fs::remove_file(&ready);
        let stdout_file = fs::File::create(&stdout_path).expect("stdout log");
        let stderr_file = fs::File::create(&stderr_path).expect("stderr log");
        let mut command = Command::new(sibling_bin("shiori-mcp"));
        clear_mcp_env(&mut command);
        command
            .arg("http")
            .arg("--runtime-dir")
            .arg(runtime)
            .arg("--listen")
            .arg("127.0.0.1:0")
            .arg("--ready-file")
            .arg(&ready)
            .env("SHIORI_SESSION_TOKEN", token)
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout_file))
            .stderr(Stdio::from(stderr_file));
        let mut child = command.spawn().expect("spawn shiori-mcp http");
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = child.try_wait().expect("try_wait") {
                let stderr = fs::read_to_string(&stderr_path).unwrap_or_default();
                panic!("shiori-mcp http exited early ({status}): {stderr}");
            }
            if ready.is_file() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "shiori-mcp http did not become ready"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let value: Value = serde_json::from_str(&fs::read_to_string(&ready).expect("ready file"))
            .expect("ready JSON");
        let addr: SocketAddr = value["listen"]
            .as_str()
            .expect("listen")
            .parse()
            .expect("listen address");
        Self {
            child,
            addr,
            token: token.to_string(),
            finished: false,
        }
    }

    fn rpc(&self, body: &Value) -> Value {
        let payload = body.to_string();
        let request = format!(
            "POST /mcp HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            self.addr,
            self.token,
            payload.len(),
            payload
        );
        let mut stream = TcpStream::connect(self.addr).expect("connect http mcp");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("read timeout");
        stream.write_all(request.as_bytes()).expect("write request");
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).expect("read response");
        let text = String::from_utf8(raw).expect("response utf8");
        let (headers, body) = text
            .split_once("\r\n\r\n")
            .expect("response has headers and body");
        assert!(
            headers.starts_with("HTTP/1.1 200") || headers.starts_with("HTTP/1.0 200"),
            "unexpected response: {headers}"
        );
        serde_json::from_str(body.trim()).expect("response JSON")
    }

    fn stop(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.finished = true;
    }
}

impl Drop for SimpleHttp {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[test]
fn tools_surface_counts_http_parity_and_rights_schema() {
    let mut fixture = fixed_clock();
    let ro = issue_session(&mut fixture.admin, "p43-ro", CapabilityTier::ReadOnly);
    let mw = issue_session(&mut fixture.admin, "p43-mw", CapabilityTier::MetadataWrite);
    let fw = issue_session(
        &mut fixture.admin,
        "p43-fw",
        CapabilityTier::FullContentWrite,
    );

    for (session, expected) in [(&ro, 13usize), (&mw, 15), (&fw, 21)] {
        let mut client = McpClient::start(&fixture.runtime, &session.token);
        client.initialize_and_notify();
        let names = tool_names(&mut client);
        assert_eq!(names.len(), expected, "tool surface: {names:?}");
        assert!(names.iter().any(|name| name == "get_rights"));
        if expected == 13 {
            let listed = client.request("tools/list", json!({}));
            let tools = listed["result"]["tools"].as_array().unwrap();
            let get_rights = tools
                .iter()
                .find(|tool| tool["name"] == json!("get_rights"))
                .expect("get_rights tool");
            assert_eq!(get_rights["inputSchema"]["required"], json!(["asset_id"]));
            assert_eq!(
                get_rights["inputSchema"]["properties"]["fields"]["items"]["enum"],
                json!([
                    "source_credential",
                    "license_scope",
                    "valid_from",
                    "valid_until",
                    "responsible_party",
                    "review_status",
                    "note"
                ])
            );
            let search = tools
                .iter()
                .find(|tool| tool["name"] == json!("search_assets"))
                .expect("search_assets");
            for key in [
                "rights_status",
                "rights_review_status",
                "rights_license_scope",
                "rights_responsible_party",
                "rights_missing_fields",
            ] {
                assert!(
                    search["inputSchema"]["properties"]["filters"]["properties"]
                        .get(key)
                        .is_some(),
                    "search filters missing {key}"
                );
            }
            let facets = tools
                .iter()
                .find(|tool| tool["name"] == json!("list_facets"))
                .expect("list_facets");
            let enum_values = facets["inputSchema"]["properties"]["fields"]["items"]["enum"]
                .as_array()
                .unwrap();
            for name in [
                "rights_status",
                "rights_review_status",
                "rights_license_scope",
                "rights_responsible_party",
            ] {
                assert!(
                    enum_values.iter().any(|value| value == &json!(name)),
                    "list_facets missing {name}"
                );
            }
        }
    }

    // stdio and HTTP expose the same read-only tool count and names.
    let mut stdio = McpClient::start(&fixture.runtime, &ro.token);
    stdio.initialize_and_notify();
    let stdio_names = tool_names(&mut stdio);
    let http = SimpleHttp::start(&fixture.runtime, &ro.token, fixture._tmp.path());
    let init = http.rpc(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "phase4_3", "version": "1.0.0" }
        }
    }));
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    let listed = http.rpc(&json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {}
    }));
    let http_names: Vec<String> = listed["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .map(|tool| tool["name"].as_str().expect("name").to_string())
        .collect();
    assert_eq!(stdio_names, http_names);
    assert_eq!(http_names.len(), 13);
    assert_eq!(
        http.rpc(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "get_rights", "arguments": { "asset_id": fixture.a.asset_id } }
        }))["result"]["isError"],
        json!(false)
    );
    http.stop();
    fixture.stop();
}

#[test]
fn get_rights_field_filtering_history_and_access_boundaries() {
    let mut fixture = fixed_clock();
    let all_session = issue_session(
        &mut fixture.admin,
        "p43-rights-all",
        CapabilityTier::ReadOnly,
    );
    revise_rights(
        &mut fixture.admin,
        &fixture.a.asset_id,
        1,
        &[
            (
                "source_credential",
                rights_update(true, Some("license-cert-17")),
            ),
            ("license_scope", rights_update(true, Some("commercial"))),
            (
                "valid_from",
                rights_update(true, Some("2026-12-01T00:00:00Z")),
            ),
            (
                "valid_until",
                rights_update(true, Some("2030-01-01T00:00:00Z")),
            ),
            ("responsible_party", rights_update(true, Some("alice"))),
            ("review_status", rights_update(true, Some("accepted"))),
            ("note", rights_update(true, Some("hidden note"))),
        ],
    );

    let mut all_client = McpClient::start(&fixture.runtime, &all_session.token);
    all_client.initialize_and_notify();
    let full = all_client.tools_call(
        "get_rights",
        json!({ "asset_id": fixture.a.asset_id, "include_history": true }),
    );
    let full = tool_ok(&full);
    let view = &full["structuredContent"];
    assert_eq!(view["asset_id"], json!(fixture.a.asset_id));
    assert_eq!(view["revision"], json!(2));
    assert_eq!(view["status"], json!("valid"));
    assert_eq!(view["fields"].as_object().unwrap().len(), 7);
    assert_eq!(view["fields"]["license_scope"]["known"], json!(true));
    assert_eq!(
        view["fields"]["license_scope"]["value"],
        json!("commercial")
    );
    assert_eq!(
        view["field_sources"]["license_scope"]["policy"],
        json!("rights_revise")
    );
    assert_eq!(
        view["field_sources"]["license_scope"]["reason"],
        json!("phase4_3 test")
    );
    assert_eq!(view["history"].as_array().unwrap().len(), 2);
    let text = full["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("status: valid"));
    assert!(text.contains("license_scope: known value=commercial"));
    assert!(text.contains("history: 2"));
    assert!(text.contains("policy=rights_revise"));

    // Field filtering returns only requested fields and sources.
    let subset = tool_ok(&all_client.tools_call(
        "get_rights",
        json!({
            "asset_id": fixture.a.asset_id,
            "fields": ["license_scope", "note"]
        }),
    ));
    let fields = subset["structuredContent"]["fields"].as_object().unwrap();
    assert_eq!(fields.len(), 2);
    assert!(fields.contains_key("license_scope"));
    assert!(fields.contains_key("note"));
    assert!(!fields.contains_key("valid_until"));
    assert!(
        !subset["structuredContent"]["field_sources"]
            .as_object()
            .unwrap()
            .contains_key("responsible_party")
    );
    assert!(subset["structuredContent"].get("history").is_none());

    // Invalid right field names are rejected by schema validation.
    let invalid = all_client.tools_call(
        "get_rights",
        json!({ "asset_id": fixture.a.asset_id, "fields": ["royalty_rate"] }),
    );
    let error = assert_error(&invalid, ErrorCode::InvalidRequest);
    assert_eq!(error["details"]["reason"], json!("invalid_value"));
    let unknown_arg = all_client.tools_call(
        "get_rights",
        json!({ "asset_id": fixture.a.asset_id, "bogus": true }),
    );
    assert_error(&unknown_arg, ErrorCode::InvalidRequest);

    // Restricted principal: only license_scope readable on asset A; other
    // assets hidden entirely.
    let restricted = issue_session(
        &mut fixture.admin,
        "p43-rights-limited",
        CapabilityTier::ReadOnly,
    );
    allow_rule(
        &mut fixture.admin,
        "p43-rights-limited",
        &[&fixture.a.asset_id],
        &["license_scope", "summary"],
    );
    let mut restricted_client = McpClient::start(&fixture.runtime, &restricted.token);
    restricted_client.initialize_and_notify();
    let limited = tool_ok(&restricted_client.tools_call(
        "get_rights",
        json!({ "asset_id": fixture.a.asset_id, "include_history": true }),
    ));
    let fields = limited["structuredContent"]["fields"].as_object().unwrap();
    assert_eq!(fields.len(), 1);
    assert_eq!(fields["license_scope"]["value"], json!("commercial"));
    assert_eq!(limited["structuredContent"]["status"], json!("unknown"));
    assert_eq!(
        limited["structuredContent"]["field_sources"]
            .as_object()
            .unwrap()
            .len(),
        1
    );
    let limited_text = limited["content"][0]["text"].as_str().unwrap();
    assert!(limited_text.contains("license_scope: known value=commercial"));
    assert!(!limited_text.contains("hidden note"));
    assert!(!limited_text.contains("cert-17"));
    assert!(!limited_text.contains("alice"));

    let explicit_hidden = restricted_client.tools_call(
        "get_rights",
        json!({ "asset_id": fixture.a.asset_id, "fields": ["note"] }),
    );
    let error = assert_error(&explicit_hidden, ErrorCode::OutOfScope);
    assert_eq!(error["details"]["reason"], json!("field_out_of_scope"));
    assert_eq!(error["details"]["field"], json!("note"));

    let hidden_asset =
        restricted_client.tools_call("get_rights", json!({ "asset_id": fixture.b.asset_id }));
    let error = assert_error(&hidden_asset, ErrorCode::NotFound);
    assert_eq!(error["code"], json!("not_found"));

    fixture.stop();
}

#[test]
fn search_and_facets_support_rights_filters_and_access_rules() {
    let mut fixture = fixed_clock();
    revise_rights(
        &mut fixture.admin,
        &fixture.a.asset_id,
        1,
        &[
            ("license_scope", rights_update(true, Some("owned"))),
            (
                "valid_until",
                rights_update(true, Some("2030-01-01T00:00:00Z")),
            ),
            ("responsible_party", rights_update(true, Some("alice"))),
            ("review_status", rights_update(true, Some("accepted"))),
        ],
    );
    revise_rights(
        &mut fixture.admin,
        &fixture.b.asset_id,
        1,
        &[
            ("license_scope", rights_update(true, Some("free"))),
            (
                "valid_until",
                rights_update(true, Some("2026-12-23T11:00:00Z")),
            ),
            ("responsible_party", rights_update(true, Some("bob"))),
            ("review_status", rights_update(true, Some("rejected"))),
        ],
    );
    revise_rights(
        &mut fixture.admin,
        &fixture.c.asset_id,
        1,
        &[("review_status", rights_update(true, Some("unknown")))],
    );

    let session = issue_session(&mut fixture.admin, "p43-search", CapabilityTier::ReadOnly);
    let mut client = McpClient::start(&fixture.runtime, &session.token);
    client.initialize_and_notify();

    let ids = |client: &mut McpClient, filters: Value| -> Vec<String> {
        let result = tool_ok(
            &client.tools_call("search_assets", json!({ "filters": filters, "limit": 10 })),
        );
        let mut ids: Vec<String> = result["structuredContent"]["items"]
            .as_array()
            .expect("items")
            .iter()
            .map(|card| card["asset_id"].as_str().expect("asset_id").to_string())
            .collect();
        ids.sort();
        ids
    };
    let mut expected_valid = vec![fixture.a.asset_id.clone()];
    expected_valid.sort();
    assert_eq!(
        ids(&mut client, json!({ "rights_status": "valid" })),
        expected_valid
    );
    assert_eq!(
        ids(&mut client, json!({ "rights_status": "expired" })),
        vec![fixture.b.asset_id.clone()]
    );
    let mut expected_unknown = vec![fixture.c.asset_id.clone(), fixture.d.asset_id.clone()];
    expected_unknown.sort();
    assert_eq!(
        ids(&mut client, json!({ "rights_status": "unknown" })),
        expected_unknown
    );
    assert_eq!(
        ids(&mut client, json!({ "rights_review_status": "accepted" })),
        vec![fixture.a.asset_id.clone()]
    );
    assert_eq!(
        ids(&mut client, json!({ "rights_review_status": "rejected" })),
        vec![fixture.b.asset_id.clone()]
    );
    assert_eq!(
        ids(&mut client, json!({ "rights_review_status": "unknown" })),
        vec![fixture.c.asset_id.clone()]
    );
    assert_eq!(
        ids(&mut client, json!({ "rights_license_scope": "owned" })),
        vec![fixture.a.asset_id.clone()]
    );
    assert_eq!(
        ids(&mut client, json!({ "rights_license_scope": "free" })),
        vec![fixture.b.asset_id.clone()]
    );
    assert_eq!(
        ids(&mut client, json!({ "rights_responsible_party": "bob" })),
        vec![fixture.b.asset_id.clone()]
    );
    assert!(ids(&mut client, json!({ "rights_license_scope": "unknown" })).is_empty());
    let mut expected_missing = vec![fixture.c.asset_id.clone(), fixture.d.asset_id.clone()];
    expected_missing.sort();
    assert_eq!(
        ids(
            &mut client,
            json!({ "rights_missing_fields": ["license_scope"] })
        ),
        expected_missing
    );
    let invalid_filter = client.tools_call(
        "search_assets",
        json!({
            "filters": { "rights_missing_fields": ["royalty_rate"] }
        }),
    );
    assert_error(&invalid_filter, ErrorCode::InvalidRequest);

    let facets = tool_ok(&client.tools_call(
        "list_facets",
        json!({
            "fields": [
                "rights_status",
                "rights_review_status",
                "rights_license_scope",
                "rights_responsible_party"
            ]
        }),
    ));
    let facet_fields = facets["structuredContent"]["fields"].as_array().unwrap();
    let find_facet = |name: &str| {
        facet_fields
            .iter()
            .find(|field| field["name"] == json!(name))
            .unwrap_or_else(|| panic!("missing facet {name}"))
    };
    let status = find_facet("rights_status");
    assert_eq!(status["unknown_count"], json!(2));
    let status_values: BTreeMap<String, u64> = status["values"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| {
            (
                value["value"].as_str().unwrap().to_string(),
                value["count"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(status_values.get("valid"), Some(&1));
    assert_eq!(status_values.get("expired"), Some(&1));
    let license = find_facet("rights_license_scope");
    assert_eq!(license["unknown_count"], json!(2));
    assert_eq!(license["values"].as_array().unwrap().len(), 2);
    let review = find_facet("rights_review_status");
    assert_eq!(review["unknown_count"], json!(1));
    assert_eq!(review["values"].as_array().unwrap().len(), 3);
    let party = find_facet("rights_responsible_party");
    assert_eq!(party["unknown_count"], json!(2));
    assert_eq!(party["values"].as_array().unwrap().len(), 2);

    // Restricted principal sees only asset A and readable rights fields.
    allow_rule(
        &mut fixture.admin,
        "p43-search-limited",
        &[&fixture.a.asset_id],
        &["license_scope", "summary"],
    );
    let limited = issue_session(
        &mut fixture.admin,
        "p43-search-limited",
        CapabilityTier::ReadOnly,
    );
    let mut limited_client = McpClient::start(&fixture.runtime, &limited.token);
    limited_client.initialize_and_notify();
    assert_eq!(
        ids(
            &mut limited_client,
            json!({ "rights_license_scope": "owned" })
        ),
        vec![fixture.a.asset_id.clone()]
    );
    let hidden_status = limited_client.tools_call(
        "search_assets",
        json!({ "filters": { "rights_status": "expired" } }),
    );
    let error = assert_error(&hidden_status, ErrorCode::OutOfScope);
    assert_eq!(error["details"]["field"], json!("valid_until"));
    let hidden_facet =
        limited_client.tools_call("list_facets", json!({ "fields": ["rights_status"] }));
    let error = assert_error(&hidden_facet, ErrorCode::OutOfScope);
    assert_eq!(error["details"]["field"], json!("valid_until"));
    let visible_facet = tool_ok(
        &limited_client.tools_call("list_facets", json!({ "fields": ["rights_license_scope"] })),
    );
    let licensed = &visible_facet["structuredContent"]["fields"][0];
    assert_eq!(licensed["name"], json!("rights_license_scope"));
    assert_eq!(licensed["values"][0]["value"], json!("owned"));
    assert_eq!(licensed["values"][0]["count"], json!(1));

    fixture.stop();
}
