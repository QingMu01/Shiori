//! Phase 6.2A Core integration tests: tenant ownership and loopback TCP
//! listeners (descriptors, authentication, limits, concurrency, shutdown).

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shiori_api::*;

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
    fn spawn(
        library: &Path,
        runtime: &Path,
        log: &Path,
        extra_args: &[&str],
        envs: &[(&str, &str)],
    ) -> Self {
        let file = File::create(log).expect("create core log");
        let err_file = file.try_clone().expect("clone log file");
        let mut command = Command::new(core_bin());
        command
            .arg("--library")
            .arg(library)
            .arg("--runtime-dir")
            .arg(runtime);
        for arg in extra_args {
            command.arg(arg);
        }
        for (key, value) in envs {
            command.env(key, value);
        }
        let child = command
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

    fn start(library: &Path, runtime: &Path, log: &Path, extra_args: &[&str]) -> (Self, ApiClient) {
        let mut proc = Self::spawn(library, runtime, log, extra_args, &[]);
        let client = proc.wait_ready();
        (proc, client)
    }

    fn wait_ready(&mut self) -> ApiClient {
        let deadline = Instant::now() + Duration::from_secs(10);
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

    fn wait_exit(&mut self, timeout: Duration) -> Option<std::process::ExitStatus> {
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

    fn stop(&mut self) {
        if self.finished {
            return;
        }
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

fn expect_api_error<T: std::fmt::Debug>(result: Result<T, ClientError>) -> ApiError {
    match result {
        Ok(value) => panic!("expected API error, got {value:?}"),
        Err(ClientError::Api(error)) => error,
        Err(other) => panic!("expected API error, got {other:?}"),
    }
}

fn read_descriptor(runtime: &Path, name: &str) -> String {
    let contents = fs::read_to_string(runtime.join(name)).expect("read descriptor");
    let trimmed = contents.trim();
    assert!(!trimmed.contains('\n'), "descriptor must be single line");
    trimmed.to_string()
}

fn read_frame_line(stream: &mut TcpStream) -> Value {
    let mut line = String::new();
    let mut reader = BufReader::new(stream);
    reader.read_line(&mut line).expect("read response line");
    serde_json::from_str(line.trim()).expect("parse response JSON")
}

#[test]
fn tenant_get_set_validation_idempotency_audit_and_backup_restore() {
    let tmp = tempfile::tempdir().expect("tmp");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let (mut core, mut admin) = CoreProc::start(&library, &runtime, &log, &[]);

    // No TCP descriptor when listeners are not requested.
    assert!(!runtime.join("data.tcp").exists());
    assert!(!runtime.join("admin.tcp").exists());
    let info = admin.admin_server_info().expect("admin server info");
    assert!(info.tenant_id.is_none());
    assert!(info.data_listen.is_none());
    assert!(info.admin_listen.is_none());

    let initial = admin.admin_tenant_get().expect("tenant get");
    assert!(initial.tenant_id.is_none());
    let stats = admin.admin_tenant_stats().expect("tenant stats");
    assert_eq!(stats.tenant_id, None);
    assert_eq!(stats.library_path, info.library_path);
    assert_eq!(stats.assets, 0);

    // Validation: format and length.
    for invalid in ["", "bad/slash", "space id", "tenant!", &"a".repeat(65)] {
        let error = expect_api_error(admin.admin_tenant_set(
            &TenantSetParams {
                tenant_id: invalid.to_string(),
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{error:?}");
        assert_eq!(error.details["field"], json!("tenant_id"));
        assert_eq!(error.details["reason"], json!("invalid_tenant_id"));
    }
    let type_error =
        expect_api_error(admin.call_value("admin.tenant.set", json!({ "tenant_id": 42 }), None));
    assert_eq!(type_error.code, ErrorCode::InvalidRequest);
    let unknown_error = expect_api_error(admin.call_value(
        "admin.tenant.set",
        json!({ "tenant_id": "good", "extra": true }),
        None,
    ));
    assert_eq!(unknown_error.details["reason"], json!("unknown_field"));

    // First set writes audit + event.
    let first = admin
        .admin_tenant_set(
            &TenantSetParams {
                tenant_id: "tenant-a".to_string(),
            },
            Some("tenant-set-1"),
        )
        .expect("set tenant");
    assert_eq!(first.tenant_id, "tenant-a");
    assert!(first.changed);
    assert_eq!(
        admin.admin_tenant_get().expect("get").tenant_id.as_deref(),
        Some("tenant-a")
    );
    let info = admin.admin_server_info().expect("admin server info");
    assert_eq!(info.tenant_id.as_deref(), Some("tenant-a"));
    let stats = admin.admin_tenant_stats().expect("tenant stats");
    assert_eq!(stats.tenant_id.as_deref(), Some("tenant-a"));
    assert_eq!(stats.library_id, info.server.library_id);

    let audit = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.tenant.set".to_string()),
            limit: Some(50),
            ..AuditReadParams::default()
        })
        .expect("audit read");
    let ok_audits: Vec<_> = audit
        .events
        .iter()
        .filter(|event| event.result == AuditOutcome::Ok)
        .collect();
    assert_eq!(ok_audits.len(), 1, "{audit:?}");
    assert_eq!(ok_audits[0].result, AuditOutcome::Ok);
    let events = admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(100),
        })
        .expect("events read");
    let changed_events: Vec<&Event> = events
        .events
        .iter()
        .filter(|event| event.event_type == "tenant.changed")
        .collect();
    assert_eq!(changed_events.len(), 1);
    assert_eq!(changed_events[0].data["tenant_id"], json!("tenant-a"));

    // Same value (with or without idempotency key) does not duplicate audit
    // or events.
    let replay = admin
        .admin_tenant_set(
            &TenantSetParams {
                tenant_id: "tenant-a".to_string(),
            },
            Some("tenant-set-1"),
        )
        .expect("idempotent replay");
    assert_eq!(replay.tenant_id, "tenant-a");
    assert!(replay.changed);
    let unchanged = admin
        .admin_tenant_set(
            &TenantSetParams {
                tenant_id: "tenant-a".to_string(),
            },
            None,
        )
        .expect("unchanged set");
    assert!(!unchanged.changed);
    let audit = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.tenant.set".to_string()),
            limit: Some(50),
            ..AuditReadParams::default()
        })
        .expect("audit read");
    assert_eq!(
        audit
            .events
            .iter()
            .filter(|event| event.result == AuditOutcome::Ok)
            .count(),
        1,
        "same tenant must not duplicate audit"
    );
    let events = admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(100),
        })
        .expect("events read");
    assert_eq!(
        events
            .events
            .iter()
            .filter(|event| event.event_type == "tenant.changed")
            .count(),
        1
    );

    // Reusing an idempotency key with different params conflicts.
    let conflict = expect_api_error(admin.admin_tenant_set(
        &TenantSetParams {
            tenant_id: "tenant-b".to_string(),
        },
        Some("tenant-set-1"),
    ));
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(
        conflict.details["reason"],
        json!("idempotency_key_reused_with_different_params")
    );

    let second = admin
        .admin_tenant_set(
            &TenantSetParams {
                tenant_id: "tenant-b".to_string(),
            },
            Some("tenant-set-2"),
        )
        .expect("set tenant b");
    assert!(second.changed);
    assert_eq!(second.tenant_id, "tenant-b");
    let audit = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.tenant.set".to_string()),
            limit: Some(50),
            ..AuditReadParams::default()
        })
        .expect("audit read");
    assert_eq!(
        audit
            .events
            .iter()
            .filter(|event| event.result == AuditOutcome::Ok)
            .count(),
        2
    );

    // Data sessions cannot call tenant admin methods.
    let mut public = ApiClient::connect_data_public(&runtime).expect("data public");
    let opened = public
        .session_open(&OpenSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "tenant-tester".to_string(),
                display_name: None,
            },
            adapter: "test".to_string(),
            client_name: None,
        })
        .expect("session open");
    let mut data = ApiClient::connect_data(&runtime, opened.token).expect("data client");
    let denied = expect_api_error(data.admin_tenant_get());
    assert_eq!(denied.code, ErrorCode::CapabilityRequired);
    let denied_set = expect_api_error(data.admin_tenant_set(
        &TenantSetParams {
            tenant_id: "other".to_string(),
        },
        None,
    ));
    assert_eq!(denied_set.code, ErrorCode::CapabilityRequired);

    // Backup and restore retain settings, including tenant_id.
    let backup_dir = tmp.path().join("backup");
    let backup = admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            None,
        )
        .expect("backup create");
    assert_eq!(backup.library_id, info.server.library_id);
    let verify = admin
        .admin_backup_verify(&BackupVerifyParams {
            path: backup_dir.to_string_lossy().into_owned(),
        })
        .expect("backup verify");
    assert!(verify.valid, "{verify:?}");
    let restored = tmp.path().join("restored-library");
    let restore = admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup_dir.to_string_lossy().into_owned(),
                target_path: restored.to_string_lossy().into_owned(),
                expected_snapshot_sha256: None,
            },
            None,
        )
        .expect("restore");
    assert_eq!(restore.library_id, info.server.library_id);

    core.stop();
    let restored_runtime = tmp.path().join("restored-runtime");
    let restored_log = tmp.path().join("restored-core.log");
    let (mut restored_core, mut restored_admin) =
        CoreProc::start(&restored, &restored_runtime, &restored_log, &[]);
    let restored_info = restored_admin
        .admin_server_info()
        .expect("restored server info");
    assert_eq!(restored_info.server.library_id, info.server.library_id);
    assert_eq!(restored_info.tenant_id.as_deref(), Some("tenant-b"));
    assert_eq!(
        restored_admin
            .admin_tenant_get()
            .expect("restored tenant")
            .tenant_id
            .as_deref(),
        Some("tenant-b")
    );
    let restored_audit = restored_admin
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.tenant.set".to_string()),
            limit: Some(50),
            ..AuditReadParams::default()
        })
        .expect("restored audit");
    assert_eq!(
        restored_audit
            .events
            .iter()
            .filter(|event| event.result == AuditOutcome::Ok)
            .count(),
        2
    );
    restored_core.stop();
}

#[test]
fn tcp_listeners_authentication_limits_concurrency_and_shutdown() {
    let tmp = tempfile::tempdir().expect("tmp");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let (mut core, mut uds_admin) = CoreProc::start(
        &library,
        &runtime,
        &log,
        &[
            "--data-listen",
            "127.0.0.1:0",
            "--admin-listen",
            "127.0.0.1:0",
        ],
    );
    let uds_info = uds_admin.admin_server_info().expect("uds info");
    let admin_addr = read_descriptor(&runtime, "admin.tcp");
    let data_addr = read_descriptor(&runtime, "data.tcp");
    assert_eq!(uds_info.admin_listen.as_deref(), Some(admin_addr.as_str()));
    assert_eq!(uds_info.data_listen.as_deref(), Some(data_addr.as_str()));
    assert_ne!(admin_addr, data_addr);
    assert!(admin_addr.starts_with("127.0.0.1:"));
    assert!(data_addr.starts_with("127.0.0.1:"));
    let admin_token = fs::read_to_string(runtime.join("admin.token"))
        .expect("admin token")
        .trim()
        .to_string();

    // Admin TCP: invalid token rejected, correct token accepted.
    let mut wrong_admin =
        ApiClient::connect_admin_tcp(&admin_addr, "wrong-token").expect("connect wrong admin");
    let error = expect_api_error(wrong_admin.admin_server_info());
    assert_eq!(error.code, ErrorCode::Unauthenticated);
    assert_eq!(error.details["reason"], json!("invalid_token"));

    let mut tcp_admin =
        ApiClient::connect_admin_tcp(&admin_addr, admin_token.clone()).expect("connect admin tcp");
    let tcp_info = tcp_admin.admin_server_info().expect("tcp admin info");
    assert_eq!(tcp_info.server.library_id, uds_info.server.library_id);

    // Data TCP: public session.open then authenticated call; wrong token fails.
    let mut public = ApiClient::connect_data_tcp_public(&data_addr).expect("data public tcp");
    let opened = public
        .session_open(&OpenSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "tcp-agent".to_string(),
                display_name: None,
            },
            adapter: "test".to_string(),
            client_name: None,
        })
        .expect("session open over tcp");
    let mut wrong_data =
        ApiClient::connect_data_tcp(&data_addr, "shiori_bad_token").expect("connect wrong data");
    let error = expect_api_error(wrong_data.server_info());
    assert_eq!(error.code, ErrorCode::Unauthenticated);
    let mut data_tcp =
        ApiClient::connect_data_tcp(&data_addr, opened.token.clone()).expect("data tcp");
    let data_info = data_tcp.server_info().expect("data tcp server info");
    assert_eq!(data_info.library_id, uds_info.server.library_id);

    // Oversized request frame returns frame_too_large and closes the TCP link.
    let mut raw = TcpStream::connect(&admin_addr).expect("raw tcp");
    raw.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut oversized = vec![b'x'; MAX_REQUEST_BYTES + 128];
    oversized.push(b'\n');
    raw.write_all(&oversized).expect("write oversized frame");
    let response = read_frame_line(&mut raw);
    assert_eq!(response["ok"], json!(false));
    assert_eq!(response["error"]["code"], json!("invalid_request"));
    assert_eq!(
        response["error"]["details"]["reason"],
        json!("frame_too_large")
    );
    let mut trailing = [0u8; 1];
    let read = raw.read(&mut trailing).unwrap_or(0);
    assert_eq!(
        read, 0,
        "server must close connection after oversized frame"
    );

    // Concurrent connections remain independent.
    let mut handles = Vec::new();
    for _ in 0..8 {
        let addr = admin_addr.clone();
        let token = admin_token.clone();
        let expected = uds_info.server.library_id.clone();
        handles.push(std::thread::spawn(move || {
            let mut client = ApiClient::connect_admin_tcp(&addr, token).expect("concurrent admin");
            let info = client.admin_server_info().expect("concurrent info");
            assert_eq!(info.server.library_id, expected);
            assert_eq!(
                client
                    .admin_tenant_get()
                    .expect("concurrent tenant")
                    .tenant_id,
                None
            );
        }));
    }
    for handle in handles {
        handle.join().expect("join concurrent worker");
    }

    // Admin TCP shutdown stops the process and cleans runtime descriptors.
    let shutdown = tcp_admin.admin_shutdown().expect("tcp shutdown");
    assert!(shutdown.shutting_down);
    let status = core.wait_exit(Duration::from_secs(5)).expect("core exit");
    assert!(status.success(), "{status}");
    drop(uds_admin);
    for channel in [Channel::Data, Channel::Admin] {
        let path = tcp_descriptor_path(&runtime, channel);
        assert!(
            !path.exists(),
            "descriptor {} must be removed",
            path.display()
        );
    }
    assert!(!runtime.join("admin.sock").exists());
    assert!(!runtime.join("data.sock").exists());
    // Admin TCP is no longer reachable.
    let offline = ApiClient::connect_admin_tcp(&admin_addr, admin_token);
    assert!(
        offline.is_err(),
        "admin TCP stayed reachable after shutdown"
    );
}

#[test]
fn non_loopback_bind_requires_explicit_env_opt_in() {
    let tmp = tempfile::tempdir().expect("tmp");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let mut proc = CoreProc::spawn(
        &library,
        &runtime,
        &log,
        &["--admin-listen", "0.0.0.0:0"],
        &[],
    );
    let status = proc
        .wait_exit(Duration::from_secs(5))
        .expect("refused exit");
    assert_eq!(status.code(), Some(5), "unexpected status {status}");
    let log_text = read_log(&log);
    assert!(
        log_text.contains("SHIORI_ALLOW_REMOTE_BIND"),
        "log must mention opt-in env: {log_text}"
    );
    assert!(!runtime.join("admin.tcp").exists());

    let runtime_allowed = tmp.path().join("runtime-allowed");
    let log_allowed = tmp.path().join("core-allowed.log");
    let mut allowed = CoreProc::spawn(
        &library,
        &runtime_allowed,
        &log_allowed,
        &["--admin-listen", "0.0.0.0:0"],
        &[("SHIORI_ALLOW_REMOTE_BIND", "1")],
    );
    let mut admin = allowed.wait_ready();
    let info = admin.admin_server_info().expect("allowed info");
    let addr = info.admin_listen.clone().expect("admin listen");
    assert!(addr.starts_with("0.0.0.0:"), "{addr}");
    assert_eq!(read_descriptor(&runtime_allowed, "admin.tcp"), addr);
    assert!(!runtime_allowed.join("data.tcp").exists());
    allowed.stop();
}
