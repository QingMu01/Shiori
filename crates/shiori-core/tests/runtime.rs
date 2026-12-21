use std::fs::{self, File};
#[cfg(unix)]
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shiori_api::{
    ApiClient, CapabilityTier, ClientError, ErrorCode, EventsReadParams, IssueSessionParams,
    IssueSessionResult, OpenSessionParams, PrincipalKind, PrincipalRef, RefreshSessionParams,
    SessionListParams, SessionStatus, SetTierParams,
};
#[cfg(unix)]
use shiori_api::{ApiRequest, ApiResponse};
use tempfile::TempDir;

fn core_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_shiori-core"))
}

struct CoreProc {
    child: Child,
    runtime: PathBuf,
    log: PathBuf,
    finished: bool,
}

impl CoreProc {
    fn spawn(library: &Path, runtime: &Path, log: &Path) -> Self {
        let file = File::create(log).expect("create core log");
        let err_file = file.try_clone().expect("clone log file");
        let child = Command::new(core_bin())
            .arg("--library")
            .arg(library)
            .arg("--runtime-dir")
            .arg(runtime)
            .stdin(Stdio::null())
            .stdout(Stdio::from(file))
            .stderr(Stdio::from(err_file))
            .spawn()
            .expect("spawn shiori-core");
        Self {
            child,
            runtime: runtime.to_path_buf(),
            log: log.to_path_buf(),
            finished: false,
        }
    }

    fn start(library: &Path, runtime: &Path, log: &Path) -> (Self, ApiClient) {
        let mut proc = Self::spawn(library, runtime, log);
        let client = proc.wait_ready();
        (proc, client)
    }

    fn wait_ready(&mut self) -> ApiClient {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                self.finished = true;
                panic!("core exited early ({status}); log: {}", read_log(&self.log));
            }
            if let Ok(mut client) = ApiClient::connect_admin(&self.runtime)
                && client.admin_server_info().is_ok()
            {
                return client;
            }
            if Instant::now() >= deadline {
                panic!(
                    "core did not become ready in time; log: {}",
                    read_log(&self.log)
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_exit(&mut self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                self.finished = true;
                return Some(status);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn stop(mut self) {
        if let Ok(mut client) = ApiClient::connect_admin(&self.runtime) {
            let _ = client.admin_shutdown();
        }
        if self.wait_exit(Duration::from_secs(5)).is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.finished = true;
        }
    }
}

impl Drop for CoreProc {
    fn drop(&mut self) {
        if !self.finished {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn read_log(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

fn wait_child_exit(child: &mut Child, timeout: Duration) -> Option<ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            return Some(status);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn issue_params(subject: &str, tier: CapabilityTier) -> IssueSessionParams {
    IssueSessionParams {
        principal: PrincipalRef {
            kind: PrincipalKind::Ai,
            id: subject.to_string(),
            display_name: Some(format!("{subject}-display")),
        },
        adapter: "mcp".to_string(),
        client_name: Some(format!("{subject}-client")),
        tier: Some(tier),
        scope: None,
        ttl_seconds: Some(60),
        quota: None,
    }
}

fn issue_session(admin: &mut ApiClient, subject: &str, tier: CapabilityTier) -> IssueSessionResult {
    admin
        .admin_session_issue(&issue_params(subject, tier))
        .expect("issue session")
}

fn expect_api_error<T: std::fmt::Debug>(result: Result<T, ClientError>) -> shiori_api::ApiError {
    match result {
        Ok(value) => panic!("expected API error, got {value:?}"),
        Err(ClientError::Api(error)) => error,
        Err(other) => panic!("expected API error, got {other:?}"),
    }
}

fn make_workspace() -> (TempDir, PathBuf, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    (tmp, library, runtime, log)
}

#[test]
fn single_instance_lock_rejects_second_core() {
    let (_tmp, library, runtime, log) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let library_json_before = fs::read(library.join("library.json")).expect("library.json");

    let runtime2 = runtime.parent().unwrap().join("runtime-second");
    let log2 = log.parent().unwrap().join("core-second.log");
    let log2_file = File::create(&log2).expect("create second log");
    let log2_err = log2_file.try_clone().expect("clone second log");
    let mut second = Command::new(core_bin())
        .arg("--library")
        .arg(&library)
        .arg("--runtime-dir")
        .arg(&runtime2)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log2_file))
        .stderr(Stdio::from(log2_err))
        .spawn()
        .expect("spawn second core");
    let status = wait_child_exit(&mut second, Duration::from_secs(5))
        .expect("second core must exit promptly");
    assert!(!status.success(), "second core must fail to acquire lock");
    let second_log = read_log(&log2);
    assert!(
        second_log.contains("already using library"),
        "unexpected second log: {second_log}"
    );
    assert!(
        !runtime2.exists(),
        "second core must not prepare runtime endpoints"
    );
    let library_json_after = fs::read(library.join("library.json")).expect("library.json");
    assert_eq!(library_json_before, library_json_after);

    let info = admin.admin_server_info().expect("first core still serves");
    assert_eq!(
        info.server.library_id,
        info.server.library_id.to_lowercase()
    );
    let session = issue_session(&mut admin, "after-lock-fail", CapabilityTier::ReadOnly);
    assert!(session.token.starts_with("shiori_"));
    proc.stop();
}

#[test]
fn dual_sessions_revoke_refresh_tier_and_restart() {
    let (_tmp, library, runtime, log) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let library_id = admin
        .admin_server_info()
        .expect("admin server info")
        .server
        .library_id;

    let a = issue_session(&mut admin, "agent-a", CapabilityTier::ReadOnly);
    let b = issue_session(&mut admin, "agent-b", CapabilityTier::ReadOnly);
    assert_ne!(a.session.session_id, b.session.session_id);
    assert_eq!(a.session.scope.library_id, library_id);

    let mut a_data = ApiClient::connect_data(&runtime, &a.token).expect("connect A");
    let mut b_data = ApiClient::connect_data(&runtime, &b.token).expect("connect B");
    assert_eq!(
        a_data.server_info().expect("A server.info").library_id,
        library_id
    );
    let who_a = a_data.session_info().expect("A session.info");
    assert!(!who_a.is_admin);
    assert_eq!(who_a.effective_tier, Some(CapabilityTier::ReadOnly));
    let session_a = who_a.session.expect("A session");
    assert_eq!(session_a.session_id, a.session.session_id);
    assert_eq!(session_a.status, SessionStatus::Active);
    assert_eq!(session_a.principal.id, "agent-a");
    assert_eq!(
        b_data
            .session_info()
            .expect("B session.info")
            .session
            .unwrap()
            .status,
        SessionStatus::Active
    );

    // Refresh with a longer TTL extends expiry for B.
    let old_expiry = b.session.expires_at.clone();
    let refreshed = admin
        .admin_session_refresh(
            &RefreshSessionParams {
                session_id: b.session.session_id.clone(),
                ttl_seconds: Some(7200),
            },
            None,
        )
        .expect("refresh B");
    assert_eq!(refreshed.session.status, SessionStatus::Active);
    assert!(
        refreshed.session.expires_at > old_expiry,
        "expires_at must extend: {} -> {}",
        old_expiry,
        refreshed.session.expires_at
    );
    // Same or shorter TTL never shortens the existing expiry.
    let extended_expiry = refreshed.session.expires_at.clone();
    let shorter = admin
        .admin_session_refresh(
            &RefreshSessionParams {
                session_id: b.session.session_id.clone(),
                ttl_seconds: Some(60),
            },
            None,
        )
        .expect("refresh B shorter");
    assert_eq!(shorter.session.expires_at, extended_expiry);
    let longer = admin
        .admin_session_refresh(
            &RefreshSessionParams {
                session_id: b.session.session_id.clone(),
                ttl_seconds: Some(2_592_000),
            },
            None,
        )
        .expect("refresh B much longer");
    assert!(longer.session.expires_at > extended_expiry);
    assert_eq!(longer.session.session_id, b.session.session_id);
    let default_ttl = admin
        .admin_session_refresh(
            &RefreshSessionParams {
                session_id: b.session.session_id.clone(),
                ttl_seconds: None,
            },
            None,
        )
        .expect("refresh B default ttl");
    assert_eq!(
        default_ttl.session.expires_at, longer.session.expires_at,
        "default 86400s TTL must not shorten a longer expiry"
    );
    assert_eq!(
        b_data
            .session_info()
            .expect("B token unchanged by refresh")
            .session
            .unwrap()
            .session_id,
        b.session.session_id
    );

    // set_tier takes effect immediately.
    let promoted = admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: b.session.session_id.clone(),
                tier: CapabilityTier::MetadataWrite,
            },
            None,
        )
        .expect("promote B");
    assert_eq!(promoted.session.tier, CapabilityTier::MetadataWrite);
    assert_eq!(
        b_data
            .session_info()
            .expect("B info after promote")
            .effective_tier,
        Some(CapabilityTier::MetadataWrite)
    );

    // Invalid tier and TTL are rejected as invalid_request.
    let bad_tier = expect_api_error(admin.call_value(
        "admin.session.set_tier",
        json!({ "session_id": b.session.session_id, "tier": "root" }),
        None,
    ));
    assert_eq!(bad_tier.code, ErrorCode::InvalidRequest);
    assert_eq!(
        bad_tier.details.get("field").and_then(Value::as_str),
        Some("tier")
    );

    let bad_ttl = expect_api_error(admin.call_value(
        "admin.session.refresh",
        json!({ "session_id": b.session.session_id, "ttl_seconds": 10 }),
        None,
    ));
    assert_eq!(bad_ttl.code, ErrorCode::InvalidRequest);
    assert_eq!(
        bad_ttl.details.get("field").and_then(Value::as_str),
        Some("ttl_seconds")
    );

    let unknown = expect_api_error(admin.admin_session_set_tier(
        &SetTierParams {
            session_id: uuid::Uuid::new_v4().to_string(),
            tier: CapabilityTier::ReadOnly,
        },
        None,
    ));
    assert_eq!(unknown.code, ErrorCode::NotFound);

    // Issue rejects idempotency keys.
    let issue_with_key = expect_api_error(admin.call_value(
        "admin.session.issue",
        serde_json::to_value(issue_params("keyed", CapabilityTier::ReadOnly)).unwrap(),
        Some("issue-key-1"),
    ));
    assert_eq!(issue_with_key.code, ErrorCode::InvalidRequest);
    assert_eq!(
        issue_with_key.details.get("reason").and_then(Value::as_str),
        Some("idempotency_key_not_supported")
    );

    // Idempotent replay and conflict for admin session writes.
    let replay_params = SetTierParams {
        session_id: b.session.session_id.clone(),
        tier: CapabilityTier::FullContentWrite,
    };
    let first = admin
        .admin_session_set_tier(&replay_params, Some("tier-key-1"))
        .expect("set tier with key");
    let second = admin
        .admin_session_set_tier(&replay_params, Some("tier-key-1"))
        .expect("replay tier key");
    assert_eq!(first.session.tier, second.session.tier);
    let replay_conflict = expect_api_error(admin.admin_session_set_tier(
        &SetTierParams {
            session_id: b.session.session_id.clone(),
            tier: CapabilityTier::ReadOnly,
        },
        Some("tier-key-1"),
    ));
    assert_eq!(replay_conflict.code, ErrorCode::Conflict);
    assert_eq!(
        replay_conflict
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("idempotency_key_reused_with_different_params")
    );
    assert_eq!(
        b_data
            .session_info()
            .expect("B after full tier")
            .effective_tier,
        Some(CapabilityTier::FullContentWrite)
    );

    // Revoke A; A fails immediately, B keeps working.
    let revoked = admin
        .admin_session_revoke(
            &shiori_api::RevokeSessionParams {
                session_id: a.session.session_id.clone(),
            },
            None,
        )
        .expect("revoke A");
    assert!(!revoked.revoked_at.is_empty());
    let a_revoked = expect_api_error(a_data.session_info());
    assert_eq!(a_revoked.code, ErrorCode::Unauthenticated);
    assert_eq!(
        a_revoked.details.get("reason").and_then(Value::as_str),
        Some("session_revoked")
    );
    assert_eq!(
        b_data
            .session_info()
            .expect("B still works")
            .session
            .unwrap()
            .session_id,
        b.session.session_id
    );

    // Revoking again is idempotent and keeps the original timestamp.
    let revoked_again = admin
        .admin_session_revoke(
            &shiori_api::RevokeSessionParams {
                session_id: a.session.session_id.clone(),
            },
            None,
        )
        .expect("revoke A again");
    assert_eq!(revoked_again.revoked_at, revoked.revoked_at);

    let audit_before = audit_count(&library, Some(&a.session.session_id));
    assert!(audit_before >= 2, "issue and revoke audits must exist");

    proc.stop();
    let (proc2, mut admin2) = CoreProc::start(&library, &runtime, &log);
    let mut a_after = ApiClient::connect_data(&runtime, &a.token).expect("connect A after restart");
    let a_restart = expect_api_error(a_after.server_info());
    assert_eq!(a_restart.code, ErrorCode::Unauthenticated);
    assert_eq!(
        a_restart.details.get("reason").and_then(Value::as_str),
        Some("session_revoked")
    );
    let mut b_after = ApiClient::connect_data(&runtime, &b.token).expect("connect B after restart");
    assert_eq!(
        b_after
            .server_info()
            .expect("B works after restart")
            .library_id,
        library_id
    );
    let listed = admin2
        .admin_session_list(&SessionListParams::default())
        .expect("list sessions");
    let listed_a = listed
        .sessions
        .iter()
        .find(|session| session.session_id == a.session.session_id)
        .expect("A listed");
    assert_eq!(listed_a.status, SessionStatus::Revoked);
    let listed_b = listed
        .sessions
        .iter()
        .find(|session| session.session_id == b.session.session_id)
        .expect("B listed");
    assert_eq!(listed_b.status, SessionStatus::Active);
    assert_eq!(listed_b.tier, CapabilityTier::FullContentWrite);
    assert!(audit_count(&library, Some(&a.session.session_id)) >= audit_before);

    let active_only = admin2
        .admin_session_list(&SessionListParams {
            include_revoked: Some(false),
        })
        .expect("list active sessions");
    assert!(
        active_only
            .sessions
            .iter()
            .all(|session| session.session_id != a.session.session_id)
    );
    assert!(
        active_only
            .sessions
            .iter()
            .any(|session| session.session_id == b.session.session_id)
    );

    proc2.stop();
}

fn audit_count(library: &Path, session_id: Option<&str>) -> i64 {
    let conn = rusqlite::Connection::open(library.join("catalog.db")).expect("open catalog");
    match session_id {
        Some(id) => conn
            .query_row(
                "SELECT COUNT(*) FROM audit_events WHERE session_id = ?1",
                [id],
                |row| row.get(0),
            )
            .expect("audit count"),
        None => conn
            .query_row("SELECT COUNT(*) FROM audit_events", [], |row| row.get(0))
            .expect("audit count"),
    }
}

#[test]
fn capability_matrix_and_unimplemented_methods() {
    let (_tmp, library, runtime, log) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let ro = issue_session(&mut admin, "ro", CapabilityTier::ReadOnly);
    let mw = issue_session(&mut admin, "mw", CapabilityTier::MetadataWrite);
    let fw = issue_session(&mut admin, "fw", CapabilityTier::FullContentWrite);

    let mut ro_data = ApiClient::connect_data(&runtime, &ro.token).expect("connect ro");
    let mut mw_data = ApiClient::connect_data(&runtime, &mw.token).expect("connect mw");
    let mut fw_data = ApiClient::connect_data(&runtime, &fw.token).expect("connect fw");

    let denied = expect_api_error(ro_data.call_value(
        "assets.update_metadata",
        json!({ "items": [] }),
        None,
    ));
    assert_eq!(denied.code, ErrorCode::CapabilityRequired);
    assert_eq!(
        denied.details.get("required_tier").and_then(Value::as_str),
        Some("metadata_write")
    );
    assert_eq!(
        denied.details.get("present_tier").and_then(Value::as_str),
        Some("read_only")
    );
    assert_eq!(
        denied.details.get("method").and_then(Value::as_str),
        Some("assets.update_metadata")
    );

    let passed = expect_api_error(mw_data.call_value(
        "assets.update_metadata",
        json!({ "items": [] }),
        None,
    ));
    assert_eq!(passed.code, ErrorCode::InvalidRequest);
    assert_eq!(
        passed.details.get("reason").and_then(Value::as_str),
        Some("empty_batch")
    );

    let denied_full = expect_api_error(mw_data.call_value(
        "assets.replace_content",
        json!({
            "asset_id": "00000000-0000-0000-0000-000000000001",
            "expected_version": "00000000-0000-0000-0000-000000000002",
            "root_id": "00000000-0000-0000-0000-000000000003",
            "source": "a.png"
        }),
        None,
    ));
    assert_eq!(denied_full.code, ErrorCode::CapabilityRequired);
    assert_eq!(
        denied_full
            .details
            .get("required_tier")
            .and_then(Value::as_str),
        Some("full_content_write")
    );

    let passed_full =
        expect_api_error(fw_data.call_value("assets.trash", json!({ "items": [] }), None));
    assert_eq!(passed_full.code, ErrorCode::InvalidRequest);
    assert_eq!(
        passed_full.details.get("reason").and_then(Value::as_str),
        Some("empty_batch")
    );
    // Read-only retrieval methods are available in every tier.
    let search = fw_data
        .call_value("assets.search", json!({}), None)
        .expect("search");
    assert_eq!(search["items"], json!([]));
    let facets = fw_data
        .call_value("facets.list", json!({}), None)
        .expect("facets");
    assert_eq!(facets["fields"].as_array().expect("fields").len(), 12);

    // Admin channel can execute ordinary methods.
    let admin_info = admin.admin_server_info().expect("admin server info");
    assert!(admin_info.server.library_id.len() > 10);

    proc.stop();
}

#[test]
fn channel_boundaries_and_admin_session_info() {
    let (_tmp, library, runtime, log) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let session = issue_session(
        &mut admin,
        "channel-agent",
        CapabilityTier::FullContentWrite,
    );
    let mut data = ApiClient::connect_data(&runtime, &session.token).expect("connect data");

    let denied = expect_api_error(data.call_value("admin.session.list", json!({}), None));
    assert_eq!(denied.code, ErrorCode::CapabilityRequired);
    assert_eq!(
        denied
            .details
            .get("required_channel")
            .and_then(Value::as_str),
        Some("admin")
    );
    assert_eq!(
        denied.details.get("method").and_then(Value::as_str),
        Some("admin.session.list")
    );

    // Admin token on the data channel is rejected as invalid_token.
    let admin_token = fs::read_to_string(runtime.join("admin.token"))
        .expect("read admin token")
        .trim()
        .to_string();
    let mut wrong_data = ApiClient::connect_data(&runtime, &admin_token).expect("connect wrong");
    let wrong = expect_api_error(wrong_data.session_info());
    assert_eq!(wrong.code, ErrorCode::Unauthenticated);
    assert_eq!(
        wrong.details.get("reason").and_then(Value::as_str),
        Some("invalid_token")
    );

    // Session token on the admin channel is rejected as invalid_token.
    #[cfg(unix)]
    {
        let response = raw_exchange(
            &runtime.join("admin.sock"),
            &json!({
                "protocol_version": "1",
                "id": "admin-with-session",
                "method": "session.info",
                "token": session.token,
            })
            .to_string(),
        );
        assert!(!response.ok);
        let error = response.error.expect("error");
        assert_eq!(error.code, ErrorCode::Unauthenticated);
        assert_eq!(
            error.details.get("reason").and_then(Value::as_str),
            Some("invalid_token")
        );
    }

    // Admin channel may execute ordinary methods; admin session.info has nulls.
    let who = admin.session_info().expect("admin session.info");
    assert!(who.is_admin);
    assert_eq!(who.effective_tier, None);
    assert!(who.session.is_none());
    assert_eq!(who.principal.id, "local-admin");

    #[cfg(unix)]
    {
        let response = raw_exchange(
            &runtime.join("admin.sock"),
            &json!({
                "protocol_version": "1",
                "id": "admin-session-info",
                "method": "session.info",
                "token": admin_token,
            })
            .to_string(),
        );
        assert!(
            response.ok,
            "raw admin session.info failed: {:?}",
            response.error
        );
        let result = response.result.expect("result");
        assert_eq!(result["is_admin"], json!(true));
        assert!(result.get("effective_tier").is_some_and(Value::is_null));
        assert!(result.get("session").is_some_and(Value::is_null));
        assert_eq!(response.id.as_deref(), Some("admin-session-info"));
    }

    assert_eq!(
        admin.server_info().expect("admin server.info").library_id,
        admin.admin_server_info().unwrap().server.library_id
    );

    proc.stop();
}

#[test]
fn events_cursor_and_gap_semantics() {
    let (_tmp, library, runtime, log) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);

    let info = admin.server_info().expect("server info");
    assert!(info.pid.is_some());
    assert_eq!(info.event_seq, Some(0));

    let empty = admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: None,
        })
        .expect("empty events");
    assert!(empty.events.is_empty());
    assert_eq!(empty.latest_seq, 0);
    assert_eq!(empty.oldest_available_seq, 0);
    assert_eq!(empty.next_seq, 0);
    assert!(!empty.has_more);
    assert!(!empty.gap);

    let s1 = issue_session(&mut admin, "ev-1", CapabilityTier::ReadOnly);
    assert_eq!(admin.server_info().expect("server info").event_seq, Some(1));
    let first = admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: None,
        })
        .expect("first events");
    assert_eq!(first.events.len(), 1);
    assert_eq!(first.events[0].seq, 1);
    assert_eq!(first.events[0].event_type, "session.changed");
    assert_eq!(
        first.events[0].data["session_id"],
        json!(s1.session.session_id)
    );
    assert_eq!(first.events[0].data["status"], json!("active"));
    assert_eq!(first.events[0].data["tier"], json!("read_only"));
    assert_eq!(first.next_seq, 1);
    assert_eq!(first.latest_seq, 1);
    assert!(!first.has_more);

    let s2 = issue_session(&mut admin, "ev-2", CapabilityTier::ReadOnly);
    let page = admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(1),
        })
        .expect("limited events");
    assert_eq!(page.events.len(), 1);
    assert_eq!(page.next_seq, 1);
    assert_eq!(page.latest_seq, 2);
    assert!(page.has_more);
    assert!(!page.gap);

    let remaining = admin
        .events_read(&EventsReadParams {
            after_seq: Some(page.next_seq),
            limit: Some(10),
        })
        .expect("continue events");
    assert_eq!(remaining.events.len(), 1);
    assert_eq!(remaining.events[0].seq, 2);
    assert_eq!(
        remaining.events[0].data["session_id"],
        json!(s2.session.session_id)
    );
    assert_eq!(remaining.next_seq, 2);
    assert!(!remaining.has_more);

    let ahead = admin
        .events_read(&EventsReadParams {
            after_seq: Some(99),
            limit: None,
        })
        .expect("ahead cursor");
    assert!(ahead.events.is_empty());
    assert_eq!(ahead.next_seq, 99);
    assert_eq!(ahead.latest_seq, 2);
    assert!(!ahead.has_more);
    assert!(!ahead.gap);

    let bad_limit = expect_api_error(admin.events_read(&EventsReadParams {
        after_seq: None,
        limit: Some(0),
    }));
    assert_eq!(bad_limit.code, ErrorCode::InvalidRequest);
    assert_eq!(
        bad_limit.details.get("field").and_then(Value::as_str),
        Some("limit")
    );
    let bad_limit = expect_api_error(admin.events_read(&EventsReadParams {
        after_seq: None,
        limit: Some(501),
    }));
    assert_eq!(bad_limit.code, ErrorCode::InvalidRequest);

    proc.stop();
    let (proc2, mut admin2) = CoreProc::start(&library, &runtime, &log);
    let after_restart = admin2
        .events_read(&EventsReadParams {
            after_seq: Some(2),
            limit: None,
        })
        .expect("after restart");
    assert!(after_restart.events.is_empty());
    assert_eq!(after_restart.next_seq, 2);
    assert_eq!(after_restart.latest_seq, 2);

    issue_session(&mut admin2, "ev-3", CapabilityTier::ReadOnly);
    let new_events = admin2
        .events_read(&EventsReadParams {
            after_seq: Some(2),
            limit: None,
        })
        .expect("new events");
    assert_eq!(new_events.events.len(), 1);
    assert_eq!(new_events.events[0].seq, 3);
    assert_eq!(new_events.next_seq, 3);
    assert_eq!(new_events.latest_seq, 3);

    // Pruning old events produces a gap for cursors that missed them.
    {
        let conn = rusqlite::Connection::open(library.join("catalog.db")).expect("open catalog");
        conn.execute("DELETE FROM events WHERE seq < 3", [])
            .expect("prune events");
    }
    let gapped = admin2
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: None,
        })
        .expect("gapped events");
    assert!(gapped.gap);
    assert_eq!(gapped.oldest_available_seq, 3);
    assert_eq!(gapped.latest_seq, 3);
    assert_eq!(gapped.events.len(), 1);
    assert_eq!(gapped.events[0].seq, 3);
    assert_eq!(gapped.next_seq, 3);
    assert!(!gapped.has_more);

    // Pruning the remaining events still reports a gap for lagging cursors.
    {
        let conn = rusqlite::Connection::open(library.join("catalog.db")).expect("open catalog");
        conn.execute("DELETE FROM events", [])
            .expect("prune all events");
    }
    let all_pruned = admin2
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: None,
        })
        .expect("all pruned events");
    assert!(all_pruned.gap);
    assert!(all_pruned.events.is_empty());
    assert_eq!(all_pruned.oldest_available_seq, 0);
    assert_eq!(all_pruned.latest_seq, 3);
    assert_eq!(all_pruned.next_seq, 0);
    assert!(!all_pruned.has_more);
    let caught_up = admin2
        .events_read(&EventsReadParams {
            after_seq: Some(3),
            limit: None,
        })
        .expect("caught up after prune");
    assert!(!caught_up.gap);
    assert!(caught_up.events.is_empty());
    assert_eq!(caught_up.latest_seq, 3);
    assert_eq!(caught_up.next_seq, 3);
    let _ = s2;
    proc2.stop();
}

#[test]
fn expired_session_is_rejected_and_refresh_revives() {
    let (_tmp, library, runtime, log) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let session = issue_session(&mut admin, "expiring", CapabilityTier::ReadOnly);
    {
        let conn = rusqlite::Connection::open(library.join("catalog.db")).expect("open catalog");
        conn.busy_timeout(Duration::from_secs(3)).unwrap();
        conn.execute(
            "UPDATE sessions SET expires_epoch = 0, expires_at = '1970-01-01T00:00:00Z' WHERE session_id = ?1",
            [&session.session.session_id],
        )
        .expect("expire session");
    }
    let mut data = ApiClient::connect_data(&runtime, &session.token).expect("connect data");
    let expired = expect_api_error(data.session_info());
    assert_eq!(expired.code, ErrorCode::Unauthenticated);
    assert_eq!(
        expired.details.get("reason").and_then(Value::as_str),
        Some("session_expired")
    );
    let listed = admin
        .admin_session_list(&SessionListParams::default())
        .expect("list sessions");
    let row = listed
        .sessions
        .iter()
        .find(|item| item.session_id == session.session.session_id)
        .expect("expired session listed");
    assert_eq!(row.status, SessionStatus::Expired);

    let refreshed = admin
        .admin_session_refresh(
            &RefreshSessionParams {
                session_id: session.session.session_id.clone(),
                ttl_seconds: Some(60),
            },
            None,
        )
        .expect("refresh expired session");
    assert_eq!(refreshed.session.status, SessionStatus::Active);
    assert_eq!(
        data.session_info()
            .expect("revived session works")
            .session
            .unwrap()
            .status,
        SessionStatus::Active
    );
    proc.stop();
}

#[cfg(unix)]
fn raw_exchange(path: &Path, line: &str) -> ApiResponse {
    use std::os::unix::net::UnixStream;
    let mut stream = UnixStream::connect(path).expect("connect endpoint");
    stream
        .write_all(format!("{line}\n").as_bytes())
        .expect("write request");
    let mut reader = BufReader::new(stream);
    let mut response_line = String::new();
    reader.read_line(&mut response_line).expect("read response");
    serde_json::from_str(&response_line).expect("decode response")
}

#[cfg(unix)]
fn raw_request(path: &Path, value: &Value, extra_after_newline: bool) -> ApiResponse {
    use std::os::unix::net::UnixStream;
    let mut stream = UnixStream::connect(path).expect("connect endpoint");
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("set timeout");
    let mut bytes = serde_json::to_vec(value).expect("encode request");
    bytes.push(b'\n');
    if extra_after_newline {
        bytes.extend_from_slice(b"{\"protocol_version\":\"1\",\"id\":\"bad\"}\n");
    }
    stream.write_all(&bytes).expect("write request");
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).expect("read response");
    serde_json::from_str(&line).expect("decode response")
}

#[cfg(unix)]
#[test]
fn protocol_robustness() {
    use std::os::unix::net::UnixStream;

    let (_tmp, library, runtime, log) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let admin_token = fs::read_to_string(runtime.join("admin.token"))
        .unwrap()
        .trim()
        .to_string();
    let admin_sock = runtime.join("admin.sock");
    let data_sock = runtime.join("data.sock");

    // Missing token.
    let response = raw_request(
        &data_sock,
        &json!({
            "protocol_version": "1",
            "id": "missing-token",
            "method": "server.info",
            "params": {},
        }),
        false,
    );
    assert_eq!(response.id.as_deref(), Some("missing-token"));
    let error = response.error.expect("error");
    assert_eq!(error.code, ErrorCode::Unauthenticated);
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("missing_token")
    );

    // Unknown method.
    let response = raw_request(
        &admin_sock,
        &json!({
            "protocol_version": "1",
            "id": "unknown-method",
            "method": "does.not.exist",
            "token": admin_token,
        }),
        false,
    );
    let error = response.error.expect("error");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("unknown_method")
    );
    assert_eq!(response.id.as_deref(), Some("unknown-method"));

    // Unknown envelope field.
    let response = raw_request(
        &admin_sock,
        &json!({
            "protocol_version": "1",
            "id": "unknown-field",
            "method": "server.info",
            "token": admin_token,
            "extra": true,
        }),
        false,
    );
    let error = response.error.expect("error");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("unknown_field")
    );
    assert_eq!(
        error.details.get("field").and_then(Value::as_str),
        Some("extra")
    );

    // Unsupported protocol version.
    let response = raw_request(
        &admin_sock,
        &json!({
            "protocol_version": "2",
            "id": "bad-version",
            "method": "server.info",
            "token": admin_token,
        }),
        false,
    );
    let error = response.error.expect("error");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("unsupported_protocol_version")
    );
    assert_eq!(
        error.details.get("supported_protocol_versions"),
        Some(&json!(["1"]))
    );

    // Malformed JSON: id is null and the connection closes.
    {
        let mut stream = UnixStream::connect(&admin_sock).expect("connect admin");
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream
            .write_all(b"{not json}\n")
            .expect("write invalid json");
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).expect("read response");
        let response: ApiResponse = serde_json::from_str(&line).expect("decode");
        assert!(response.id.is_none());
        let error = response.error.expect("error");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.message, "request is not valid JSON");
        let mut rest = String::new();
        assert_eq!(reader.read_to_string(&mut rest).expect("read eof"), 0);
    }

    // Two requests in one write on one connection keep their own ids.
    {
        let mut stream = UnixStream::connect(&admin_sock).expect("connect admin");
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let request1 = serde_json::to_string(&ApiRequest::new(
            "echo-1",
            "admin.server.info",
            json!({}),
            Some(admin_token.clone()),
        ))
        .unwrap();
        let request2 = serde_json::to_string(&ApiRequest::new(
            "echo-2",
            "server.info",
            json!({}),
            Some(admin_token.clone()),
        ))
        .unwrap();
        let payload = format!("{request1}\n{request2}\n");
        stream.write_all(payload.as_bytes()).unwrap();
        let mut reader = BufReader::new(stream);
        let mut line1 = String::new();
        let mut line2 = String::new();
        reader.read_line(&mut line1).unwrap();
        reader.read_line(&mut line2).unwrap();
        let response1: ApiResponse = serde_json::from_str(&line1).unwrap();
        let response2: ApiResponse = serde_json::from_str(&line2).unwrap();
        assert!(response1.ok);
        assert_eq!(response1.id.as_deref(), Some("echo-1"));
        assert!(response2.ok);
        assert_eq!(response2.id.as_deref(), Some("echo-2"));
    }

    // Half packet followed by disconnect does not harm the server.
    {
        let mut stream = UnixStream::connect(&data_sock).expect("connect data");
        stream
            .write_all(b"{\"protocol_version\":\"1\",\"id\":\"half\"")
            .unwrap();
        drop(stream);
        std::thread::sleep(Duration::from_millis(50));
    }

    // Oversized frame: invalid_request with frame_too_large then close.
    {
        let mut stream = UnixStream::connect(&admin_sock).expect("connect admin");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let oversized = vec![b'x'; shiori_api::MAX_REQUEST_BYTES];
        stream
            .write_all(&oversized)
            .expect("write oversized request");
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .expect("read oversized response");
        let response: ApiResponse = serde_json::from_str(&line).expect("decode response");
        assert!(!response.ok);
        assert!(response.id.is_none());
        let error = response.error.expect("error");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(
            error.details.get("reason").and_then(Value::as_str),
            Some("frame_too_large")
        );
        assert_eq!(
            error.details.get("max_bytes").and_then(Value::as_u64),
            Some(shiori_api::MAX_REQUEST_BYTES as u64)
        );
        let mut rest = String::new();
        assert_eq!(reader.read_to_string(&mut rest).expect("read eof"), 0);
    }

    // Server remains healthy after protocol errors.
    let info = admin.admin_server_info().expect("server healthy");
    assert!(!info.server.library_id.is_empty());
    proc.stop();
}

#[cfg(unix)]
#[test]
fn runtime_and_token_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let (_tmp, library, runtime, log) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);

    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&library), 0o700);
    assert_eq!(mode(&runtime), 0o700);
    assert_eq!(mode(&runtime.join("admin.token")), 0o600);
    assert_eq!(mode(&runtime.join("admin.sock")), 0o600);
    assert_eq!(mode(&runtime.join("data.sock")), 0o600);
    for sub in ["blobs", "derived", "tmp"] {
        assert_eq!(mode(&library.join(sub)), 0o700);
    }

    let admin_token_contents = fs::read_to_string(runtime.join("admin.token")).unwrap();
    let token_trimmed = admin_token_contents.trim();
    assert_eq!(token_trimmed.len(), 64);
    assert!(token_trimmed.chars().all(|ch| ch.is_ascii_hexdigit()));

    let session = issue_session(&mut admin, "log-check", CapabilityTier::ReadOnly);
    let log_contents = read_log(&log);
    assert!(!log_contents.contains(token_trimmed));
    assert!(!log_contents.contains(&session.token));
    assert!(!log_contents.contains(&session.token[session.token.len() - 64..]));
    proc.stop();

    // A token file with overly broad permissions is refused.
    let tmp2 = tempfile::tempdir().unwrap();
    let library2 = tmp2.path().join("library");
    let runtime2 = tmp2.path().join("runtime");
    fs::create_dir_all(&runtime2).unwrap();
    fs::set_permissions(&runtime2, fs::Permissions::from_mode(0o700)).unwrap();
    let token_path = runtime2.join("admin.token");
    fs::write(&token_path, format!("{}\n", "a".repeat(64))).unwrap();
    fs::set_permissions(&token_path, fs::Permissions::from_mode(0o600)).unwrap();
    fs::set_permissions(&token_path, fs::Permissions::from_mode(0o644)).unwrap();
    let log2 = tmp2.path().join("core.log");
    let log2_file = File::create(&log2).unwrap();
    let log2_err = log2_file.try_clone().unwrap();
    let mut refused = Command::new(core_bin())
        .arg("--library")
        .arg(&library2)
        .arg("--runtime-dir")
        .arg(&runtime2)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log2_file))
        .stderr(Stdio::from(log2_err))
        .spawn()
        .unwrap();
    let status = wait_child_exit(&mut refused, Duration::from_secs(5))
        .expect("core with bad token perms must exit");
    assert!(!status.success());
    let refused_log = read_log(&log2);
    assert!(
        refused_log.contains("0600"),
        "expected permission error, got: {refused_log}"
    );
    assert!(!runtime2.join("admin.sock").exists());
    assert_eq!(
        fs::read_to_string(&token_path).unwrap().trim(),
        "a".repeat(64)
    );
}

#[test]
fn incompatible_library_schema_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    fs::create_dir_all(&library).unwrap();
    let library_json = json!({
        "library_id": uuid::Uuid::new_v4().to_string(),
        "schema_version": 99,
        "created_at": "2026-12-17T10:00:00Z",
    });
    fs::write(
        library.join("library.json"),
        serde_json::to_vec_pretty(&library_json).unwrap(),
    )
    .unwrap();
    let log = tmp.path().join("core.log");
    let log_file = File::create(&log).unwrap();
    let log_err = log_file.try_clone().unwrap();
    let mut child = Command::new(core_bin())
        .arg("--library")
        .arg(&library)
        .arg("--runtime-dir")
        .arg(&runtime)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err))
        .spawn()
        .unwrap();
    let status =
        wait_child_exit(&mut child, Duration::from_secs(5)).expect("incompatible schema must exit");
    assert!(!status.success());
    assert_eq!(status.code(), Some(4));
    let contents = read_log(&log);
    assert!(
        contents.contains("newer than supported"),
        "unexpected log: {contents}"
    );
    assert!(!library.join("catalog.db").exists());
    assert!(!runtime.exists());
}

#[test]
fn session_open_self_service_and_unlimited_expiry() {
    let (_tmp, library, runtime, log) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let library_id = admin
        .admin_server_info()
        .expect("admin server info")
        .server
        .library_id;

    let open_params = OpenSessionParams {
        principal: PrincipalRef {
            kind: PrincipalKind::Human,
            id: "local-user".to_string(),
            display_name: None,
        },
        adapter: "cli".to_string(),
        client_name: Some("auto-session".to_string()),
    };
    let opened = ApiClient::open_session(&runtime, &open_params).expect("session.open");
    assert_eq!(opened.session.tier, CapabilityTier::ReadOnly);
    assert_eq!(opened.session.scope.library_id, library_id);
    assert_eq!(opened.session.status, SessionStatus::Active);
    assert!(opened.session.never_expires);
    assert_eq!(opened.session.expires_at, "9999-12-31T23:59:59Z");
    assert_eq!(opened.session.principal.kind, PrincipalKind::Human);

    let mut data = ApiClient::connect_data(&runtime, &opened.token).expect("connect data");
    let who = data.session_info().expect("session.info");
    assert_eq!(who.effective_tier, Some(CapabilityTier::ReadOnly));
    assert!(who.session.expect("session").never_expires);

    // session.open rejects token on the data channel, admin channel calls,
    // idempotency keys and privilege fields.
    let mut with_token = ApiClient::connect_data(&runtime, &opened.token).expect("connect token");
    let token_error = expect_api_error(with_token.call_value(
        "session.open",
        serde_json::to_value(&open_params).unwrap(),
        None,
    ));
    assert_eq!(token_error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        token_error.details.get("reason").and_then(Value::as_str),
        Some("token_not_allowed")
    );
    let admin_error = expect_api_error(admin.call_value(
        "session.open",
        serde_json::to_value(&open_params).unwrap(),
        None,
    ));
    assert_eq!(admin_error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        admin_error.details.get("reason").and_then(Value::as_str),
        Some("data_channel_only")
    );
    let mut public = ApiClient::connect_data_public(&runtime).expect("connect public");
    let key_error = expect_api_error(public.call_value(
        "session.open",
        serde_json::to_value(&open_params).unwrap(),
        Some("open-key-1"),
    ));
    assert_eq!(key_error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        key_error.details.get("reason").and_then(Value::as_str),
        Some("idempotency_key_not_supported")
    );
    let mut elevated = serde_json::to_value(&open_params).unwrap();
    elevated["tier"] = json!("full_content_write");
    let tier_error = expect_api_error(public.call_value("session.open", elevated, None));
    assert_eq!(tier_error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        tier_error.details.get("reason").and_then(Value::as_str),
        Some("unknown_field")
    );

    // Only a human admin can elevate the self-service session; the token and
    // unlimited expiry stay unchanged.
    let promoted = admin
        .admin_session_set_tier(
            &SetTierParams {
                session_id: opened.session.session_id.clone(),
                tier: CapabilityTier::MetadataWrite,
            },
            None,
        )
        .expect("promote auto session");
    assert_eq!(promoted.session.tier, CapabilityTier::MetadataWrite);
    assert!(promoted.session.never_expires);
    assert_eq!(
        data.session_info()
            .expect("info after tier change")
            .effective_tier,
        Some(CapabilityTier::MetadataWrite)
    );
    assert!(audit_count(&library, Some(&opened.session.session_id)) >= 1);

    // Manual issuance also accepts ttl_seconds = 0 for unlimited expiry, and
    // refresh can promote a finite session to unlimited without shortening it.
    let unlimited = admin
        .admin_session_issue(&IssueSessionParams {
            principal: open_params.principal.clone(),
            adapter: "mcp".to_string(),
            client_name: None,
            tier: None,
            scope: None,
            ttl_seconds: Some(0),
            quota: None,
        })
        .expect("issue unlimited session");
    assert!(unlimited.session.never_expires);
    assert_eq!(unlimited.session.expires_at, "9999-12-31T23:59:59Z");
    let finite = issue_session(&mut admin, "finite", CapabilityTier::ReadOnly);
    assert!(!finite.session.never_expires);
    let extended = admin
        .admin_session_refresh(
            &RefreshSessionParams {
                session_id: finite.session.session_id.clone(),
                ttl_seconds: Some(0),
            },
            None,
        )
        .expect("refresh to unlimited");
    assert!(extended.session.never_expires);
    assert_eq!(extended.session.expires_at, "9999-12-31T23:59:59Z");
    let shortened_attempt = admin
        .admin_session_refresh(
            &RefreshSessionParams {
                session_id: finite.session.session_id.clone(),
                ttl_seconds: Some(60),
            },
            None,
        )
        .expect("refresh finite on unlimited");
    assert!(shortened_attempt.session.never_expires);
    assert_eq!(shortened_attempt.session.expires_at, "9999-12-31T23:59:59Z");

    let bad_ttl = expect_api_error(admin.call_value(
        "admin.session.refresh",
        json!({ "session_id": finite.session.session_id, "ttl_seconds": 1 }),
        None,
    ));
    assert_eq!(bad_ttl.code, ErrorCode::InvalidRequest);
    assert_eq!(
        bad_ttl.details.get("reason").and_then(Value::as_str),
        Some("out_of_range")
    );

    let listed = admin
        .admin_session_list(&SessionListParams::default())
        .expect("list sessions");
    assert!(listed
        .sessions
        .iter()
        .any(|session| session.session_id == opened.session.session_id && session.never_expires));
    proc.stop();
}
