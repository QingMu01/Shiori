use super::support::*;
use super::*;

#[test]
fn http_auto_session_ready_file_token_reuse_and_revoke_reopen() {
    let mut fixture = Fixture::setup();
    let state_dir = fixture._tmp.path().join("http-auto-state");
    let state = state_dir.to_string_lossy().into_owned();
    let envs = [
        ("SHIORI_STATE_DIR", state.as_str()),
        ("SHIORI_PRINCIPAL_ID", "http-auto"),
        ("SHIORI_CLIENT_NAME", "auto-http"),
    ];
    let ready1 = fixture._tmp.path().join("http-auto-ready-1.json");
    let stdout1 = fixture._tmp.path().join("http-auto-1.stdout");
    let stderr1 = fixture._tmp.path().join("http-auto-1.stderr");
    let server = HttpServer::start_with_env(
        &fixture.runtime,
        None,
        &envs,
        &[],
        "127.0.0.1:0",
        &ready1,
        &stdout1,
        &stderr1,
    );
    assert!(server.token.starts_with("shiori_"));
    assert!(!server.stderr().contains(&server.token));
    let raw = fs::read(&ready1).expect("read auto ready file");
    let ready_value: Value = serde_json::from_slice(&raw).expect("ready json");
    assert_eq!(ready_value["token"], json!(server.token));

    let init = server.rpc(&rpc_request(
        json!(1),
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "auto-http", "version": "1" }
        }),
    ));
    assert_eq!(init["result"]["protocolVersion"], json!("2025-06-18"));
    let listed = server.rpc(&rpc_request(json!(2), "tools/list", json!({})));
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 13);

    let sessions = fixture
        .admin
        .admin_session_list(&SessionListParams::default())
        .expect("list sessions")
        .sessions;
    let auto = sessions
        .iter()
        .find(|session| session.principal.id == "http-auto")
        .expect("auto session");
    assert_eq!(auto.tier, CapabilityTier::ReadOnly);
    assert_eq!(auto.adapter, "mcp");
    assert_eq!(auto.client_name.as_deref(), Some("auto-http"));
    assert!(auto.never_expires);
    let first_session_id = auto.session_id.clone();

    let ready2 = fixture._tmp.path().join("http-auto-ready-2.json");
    let stdout2 = fixture._tmp.path().join("http-auto-2.stdout");
    let stderr2 = fixture._tmp.path().join("http-auto-2.stderr");
    let server2 = HttpServer::start_with_env(
        &fixture.runtime,
        None,
        &envs,
        &[],
        "127.0.0.1:0",
        &ready2,
        &stdout2,
        &stderr2,
    );
    assert_eq!(server2.token, server.token);
    let count = fixture
        .admin
        .admin_session_list(&SessionListParams::default())
        .expect("list sessions")
        .sessions
        .iter()
        .filter(|session| session.principal.id == "http-auto")
        .count();
    assert_eq!(count, 1);
    let _ = server2.shutdown();

    fixture
        .admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: first_session_id.clone(),
                tier: CapabilityTier::MetadataWrite,
            },
            None,
        )
        .expect("elevate auto session");
    let listed = server.rpc(&rpc_request(json!(3), "tools/list", json!({})));
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 15);

    fixture
        .admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: first_session_id.clone(),
            },
            None,
        )
        .expect("revoke auto session");
    let listed = server.rpc(&rpc_request(json!(4), "tools/list", json!({})));
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 13);
    let sessions = fixture
        .admin
        .admin_session_list(&SessionListParams::default())
        .expect("list sessions")
        .sessions;
    let auto_sessions: Vec<_> = sessions
        .iter()
        .filter(|session| session.principal.id == "http-auto")
        .collect();
    assert_eq!(auto_sessions.len(), 2);
    assert!(
        auto_sessions
            .iter()
            .any(|session| session.session_id != first_session_id && session.never_expires)
    );

    let status = server.shutdown();
    #[cfg(unix)]
    {
        assert!(status.success());
        assert!(!ready1.exists(), "ready file must be removed on exit");
    }
    #[cfg(not(unix))]
    let _ = status;
    fixture.stop();
}
