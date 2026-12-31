use std::fs;

use serde_json::{Value, json};
use shiori_api::{RevokeSessionParams, SessionListParams, SessionStatus};

use super::support::*;

fn mutate_library(
    fixture: &WorkspaceFixture,
    alias: &str,
    mutate: impl FnOnce(&mut shiori_hub::LibraryRecord),
) {
    let hub = fixture.hub();
    let mut state = hub.load_state().expect("load hub state");
    let record = state
        .libraries
        .iter_mut()
        .find(|library| library.alias == alias)
        .expect("registered library");
    mutate(record);
    hub.save_state(&mut state).expect("save hub state");
}

fn assert_conflict(response: &Value, reason: &str, alias: &str, library_id: &str) {
    assert_eq!(
        tool_error_code(response),
        Some("conflict"),
        "unexpected response: {response}"
    );
    assert_eq!(tool_error_reason(response), Some(reason));
    let error = &response["result"]["structuredContent"]["error"];
    assert_eq!(error["details"]["library_alias"], json!(alias));
    assert_eq!(error["details"]["library_id"], json!(library_id));
}

#[test]
fn workspace_errors_map_library_mismatch_data_only_and_offline() {
    let mut fixture = WorkspaceFixture::setup();
    let mut client = fixture.start_mcp();
    client.initialize_and_notify();
    let initial = client.tools_call(
        "search_assets",
        json!({ "query": "Hero", "library": "core-b" }),
    );
    assert_eq!(initial["result"]["isError"], json!(false), "{initial}");

    // Registration runtime now serves another library -> library_mismatch.
    let original_runtime = fixture.b.runtime_dir();
    mutate_library(&fixture, "core-b", |record| {
        record.runtime_dir = fixture.a.runtime_dir();
    });
    let mismatch = client.tools_call(
        "search_assets",
        json!({ "query": "Hero", "library": "core-b" }),
    );
    assert_conflict(
        &mismatch,
        "library_mismatch",
        "core-b",
        &fixture.b.library_id,
    );
    let serialized = serde_json::to_string(&mismatch).unwrap();
    assert!(!serialized.contains(&fixture.a.library_id));
    assert!(!serialized.contains(&fixture.a.runtime_dir()));
    assert!(!serialized.contains("core-a"));
    mutate_library(&fixture, "core-b", |record| {
        record.runtime_dir = original_runtime.clone();
    });

    // TCP transport registrations are not supported by workspace data-only mode.
    mutate_library(&fixture, "core-b", |record| {
        record.data_address = Some("127.0.0.1:41000".to_string());
    });
    let tcp = client.tools_call(
        "search_assets",
        json!({ "query": "Hero", "library": "core-b" }),
    );
    assert_conflict(
        &tcp,
        "data_only_unsupported",
        "core-b",
        &fixture.b.library_id,
    );
    mutate_library(&fixture, "core-b", |record| {
        record.data_address = None;
    });

    // A runtime exposing only a TCP descriptor maps to data_only_unsupported.
    let descriptor_dir = tempfile::tempdir().expect("descriptor runtime");
    fs::write(descriptor_dir.path().join("data.tcp"), "127.0.0.1:41000\n")
        .expect("write descriptor");
    let descriptor_runtime = descriptor_dir.path().to_string_lossy().into_owned();
    mutate_library(&fixture, "core-b", |record| {
        record.runtime_dir = descriptor_runtime.clone();
    });
    let descriptor = client.tools_call(
        "search_assets",
        json!({ "query": "Hero", "library": "core-b" }),
    );
    assert_conflict(
        &descriptor,
        "data_only_unsupported",
        "core-b",
        &fixture.b.library_id,
    );
    assert!(
        !serde_json::to_string(&descriptor)
            .unwrap()
            .contains(&descriptor_runtime)
    );
    mutate_library(&fixture, "core-b", |record| {
        record.runtime_dir = original_runtime.clone();
    });

    // Workspace mode never restarts a previously connected Core that was
    // stopped externally; it reports the library as offline.
    fixture.b.ws.stop_core();
    let offline = client.tools_call(
        "search_assets",
        json!({ "query": "Hero", "library": "core-b" }),
    );
    assert_conflict(&offline, "library_offline", "core-b", &fixture.b.library_id);
    let error = &offline["result"]["structuredContent"]["error"];
    if let Some(outcome) = error["details"].get("connect_outcome") {
        assert!(outcome.is_string());
    }
    let text = serde_json::to_string(&offline).unwrap();
    assert!(!text.contains(&original_runtime));
    assert!(!text.contains(&fixture.b.library_dir()));

    client.close_and_wait();
    drop(fixture);
}

fn mcp_sessions(admin: &mut shiori_api::ApiClient) -> Vec<shiori_api::SessionInfo> {
    admin
        .admin_session_list(&SessionListParams {
            include_revoked: Some(true),
        })
        .expect("list sessions")
        .sessions
        .into_iter()
        .filter(|session| session.adapter == "mcp" && session.principal.id == "mcp-client")
        .collect()
}

#[test]
fn workspace_session_revokes_reopen_and_on_demand_core_persists() {
    let mut fixture = WorkspaceFixture::setup();
    fixture.b.ws.stop_core();
    let core_bin_text = core_bin().to_string_lossy().into_owned();
    let mut client = fixture.start_mcp_with_env(&[("SHIORI_CORE_BIN", core_bin_text.as_str())]);
    let init = client.initialize();
    assert!(init.get("error").is_none(), "initialize failed: {init}");
    client.write_value(&json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    }));
    let listed = client.request("tools/list", json!({}));
    assert!(listed["error"].is_null(), "tools/list failed: {listed}");
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 13);

    // First call opens a read-only auto session on the default library.
    let first = client.tools_call("search_assets", json!({ "query": "Hero" }));
    assert_eq!(first["result"]["isError"], json!(false), "{first}");
    let before_revoke = mcp_sessions(&mut fixture.a.admin);
    let active_before: Vec<&shiori_api::SessionInfo> = before_revoke
        .iter()
        .filter(|session| session.status == SessionStatus::Active)
        .collect();
    assert_eq!(active_before.len(), 1, "{before_revoke:?}");
    assert_eq!(active_before[0].adapter, "mcp");
    assert!(active_before[0].never_expires);
    assert_eq!(active_before[0].tier, shiori_api::CapabilityTier::ReadOnly);

    fixture
        .a
        .admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: active_before[0].session_id.clone(),
            },
            None,
        )
        .expect("revoke workspace session");
    let after_revoke = client.tools_call("search_assets", json!({ "query": "Hero" }));
    assert_eq!(
        after_revoke["result"]["isError"],
        json!(false),
        "{after_revoke}"
    );
    let sessions = mcp_sessions(&mut fixture.a.admin);
    let active: Vec<&shiori_api::SessionInfo> = sessions
        .iter()
        .filter(|session| session.status == SessionStatus::Active)
        .collect();
    assert_eq!(active.len(), 1, "{sessions:?}");
    assert_ne!(active[0].session_id, active_before[0].session_id);

    // Stopped library Core is started on demand with its own runtime directory;
    // the adapter exits without stopping it.
    let a_started_at = fixture.a.admin.server_info().expect("a info").started_at;
    let started = client.tools_call(
        "search_assets",
        json!({ "query": "Hero", "library": "core-b" }),
    );
    assert_eq!(started["result"]["isError"], json!(false), "{started}");
    assert_eq!(
        started["result"]["structuredContent"]["library_alias"],
        json!("core-b")
    );
    let mut spawned = UnmanagedCore::new(fixture.b.ws.runtime.clone());
    let info = spawned.server_info();
    assert_eq!(info.library_id, fixture.b.library_id);
    // The pre-existing default Core was reused, not restarted.
    let a_after = fixture.a.admin.server_info().expect("a info after");
    assert_eq!(a_after.started_at, a_started_at);
    assert_eq!(a_after.library_id, fixture.a.library_id);

    let status = client.close_and_wait();
    assert!(
        status.success(),
        "workspace stdio should exit cleanly: {status}"
    );
    // Spawned Core outlives the adapter and is still serving the same library.
    let after_exit = spawned.server_info();
    assert_eq!(after_exit.library_id, fixture.b.library_id);
    assert_eq!(after_exit.started_at, info.started_at);
    spawned.stop();
    drop(fixture);
}
