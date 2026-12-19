use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::json;
use shiori_api::*;
use tempfile::TempDir;

const TINY_PNG_HEX: &str = "89504e470d0a1a0a0000000d4948445200000004000000040806000000a9f19e7e0000001249444154789c63389162f41f1933902e0000029725d16361c04b0000000049454e44ae426082";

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
    fn start_env(
        library: &Path,
        runtime: &Path,
        log: &Path,
        envs: &[(&str, &str)],
    ) -> (Self, ApiClient) {
        let file = File::create(log).expect("create core log");
        let err_file = file.try_clone().expect("clone log file");
        let mut command = Command::new(core_bin());
        command
            .arg("--library")
            .arg(library)
            .arg("--runtime-dir")
            .arg(runtime)
            .stdin(Stdio::null())
            .stdout(Stdio::from(file))
            .stderr(Stdio::from(err_file));
        for (key, value) in envs {
            command.env(key, value);
        }
        let mut proc = Self {
            child: command.spawn().expect("spawn shiori-core"),
            runtime: runtime.to_path_buf(),
            log: log.to_path_buf(),
            finished: false,
        };
        let client = proc.wait_ready();
        (proc, client)
    }

    fn start_clock(library: &Path, runtime: &Path, log: &Path, clock: &str) -> (Self, ApiClient) {
        Self::start_env(
            library,
            runtime,
            log,
            &[
                ("SHIORI_ALLOW_TEST_FAULTS", "1"),
                ("SHIORI_TEST_CLOCK_RFC3339", clock),
            ],
        )
    }

    fn wait_ready(&mut self) -> ApiClient {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                self.finished = true;
                panic!(
                    "core exited early ({status}); log: {}",
                    fs::read_to_string(&self.log).unwrap_or_default()
                );
            }
            if let Ok(mut client) = ApiClient::connect_admin(&self.runtime)
                && client.admin_server_info().is_ok()
            {
                return client;
            }
            if Instant::now() >= deadline {
                panic!(
                    "core did not become ready; log: {}",
                    fs::read_to_string(&self.log).unwrap_or_default()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn stop(mut self) {
        if let Ok(mut client) = ApiClient::connect_admin(&self.runtime) {
            let _ = client.admin_shutdown();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if self.child.try_wait().expect("try_wait").is_some() {
                self.finished = true;
                break;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                self.finished = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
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

fn expect_api_error<T: std::fmt::Debug>(result: Result<T, ClientError>) -> ApiError {
    match result {
        Ok(value) => panic!("expected API error, got {value:?}"),
        Err(ClientError::Api(error)) => error,
        Err(other) => panic!("expected API error, got {other:?}"),
    }
}

fn decode_hex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).expect("hex"))
        .collect()
}

struct Workspace {
    _tmp: TempDir,
    library: PathBuf,
    runtime: PathBuf,
    log: PathBuf,
    samples_root: PathBuf,
    proc: Option<CoreProc>,
    admin: ApiClient,
    clock: String,
}

impl Workspace {
    fn start() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let library = tmp.path().join("library");
        let runtime = tmp.path().join("runtime");
        let log = tmp.path().join("core.log");
        let samples_root = tmp.path().join("samples");
        fs::create_dir_all(&samples_root).expect("samples dir");
        let clock = "2026-12-19T10:00:00Z".to_string();
        let (proc, admin) = CoreProc::start_clock(&library, &runtime, &log, &clock);
        Self {
            _tmp: tmp,
            library,
            runtime,
            log,
            samples_root,
            proc: Some(proc),
            admin,
            clock,
        }
    }

    fn restart_at(&mut self, clock: &str) {
        if let Some(proc) = self.proc.take() {
            proc.stop();
        }
        self.clock = clock.to_string();
        let (proc, admin) = CoreProc::start_clock(&self.library, &self.runtime, &self.log, clock);
        self.proc = Some(proc);
        self.admin = admin;
    }

    fn temp_path(&self, name: &str) -> PathBuf {
        self._tmp.path().join(name)
    }

    fn add_import_root(&mut self) -> String {
        let existing = self
            .admin
            .admin_import_root_list()
            .expect("list import roots")
            .roots;
        if let Some(root) = existing.into_iter().next() {
            return root.root_id;
        }
        self.admin
            .admin_import_root_add(
                &AddImportRootParams {
                    path: self.samples_root.to_string_lossy().into_owned(),
                    label: Some("samples".to_string()),
                },
                None,
            )
            .expect("add import root")
            .root
            .root_id
    }

    fn import_static_assets(&mut self, count: usize) -> Vec<(String, String)> {
        let root_id = self.add_import_root();
        let bytes = decode_hex(TINY_PNG_HEX);
        let mut items = Vec::with_capacity(count);
        for index in 0..count {
            let name = format!("img-{index:02}.png");
            fs::write(self.samples_root.join(&name), &bytes).expect("write png");
            items.push(ImportManifestItem {
                source: name,
                files: None,
                metadata: Some(MetadataFields {
                    title: Some(format!("测试图{index}")),
                    ..MetadataFields::default()
                }),
                placement: None,
                frame_structure: Some(FrameStructureSpec {
                    mode: FrameStructureMode::Single,
                    grid: None,
                    empty_keys: None,
                    frames: None,
                    sequences: None,
                }),
            });
        }
        let plan = self
            .admin
            .assets_import_plan(
                &ImportPlanParams {
                    root_id: Some(root_id),
                    upload_id: None,
                    manifest: ImportManifest { items },
                    preview_options: None,
                },
                None,
            )
            .expect("plan import");
        assert_eq!(plan.status, BatchStatus::Succeeded, "{plan:?}");
        let commit = self
            .admin
            .assets_import_commit(
                &ImportCommitParams {
                    draft_id: plan.draft_id,
                },
                None,
            )
            .expect("commit import");
        let job = self.wait_job(&commit.job_id);
        assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
        let result = match job.result.expect("job result") {
            JobResult::ImportCommit(result) => result,
            other => panic!("unexpected job result {other:?}"),
        };
        result
            .items
            .into_iter()
            .map(|item| {
                (
                    item.asset_id.expect("asset id"),
                    item.version_id.expect("version id"),
                )
            })
            .collect()
    }

    fn wait_job(&mut self, job_id: &str) -> JobView {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let job = self
                .admin
                .jobs_get(&GetJobParams {
                    job_id: job_id.to_string(),
                })
                .expect("jobs.get");
            if job.status.is_terminal() {
                return job;
            }
            assert!(Instant::now() < deadline, "job timeout: {job:?}");
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn issue(&mut self, subject: &str, tier: CapabilityTier) -> IssueSessionResult {
        self.admin
            .admin_session_issue(&IssueSessionParams {
                principal: PrincipalRef {
                    kind: PrincipalKind::Ai,
                    id: subject.to_string(),
                    display_name: None,
                },
                adapter: "mcp".to_string(),
                client_name: None,
                tier: Some(tier),
                scope: None,
                ttl_seconds: Some(86400),
                quota: None,
            })
            .expect("issue session")
    }

    fn data_client(&self, token: &str) -> ApiClient {
        ApiClient::connect_data(&self.runtime, token.to_string()).expect("connect data")
    }

    fn get_asset(&mut self, asset_id: &str) -> AssetView {
        self.admin
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: asset_id.to_string(),
                    version_id: None,
                }],
                include_suggestions: None,
            })
            .expect("assets.get")
            .items
            .into_iter()
            .next()
            .expect("item")
            .asset
            .expect("asset")
    }

    fn events(&mut self) -> Vec<Event> {
        self.admin
            .events_read(&EventsReadParams {
                after_seq: Some(0),
                limit: Some(500),
            })
            .expect("events.read")
            .events
    }

    fn audit(&mut self) -> Vec<AuditEventView> {
        self.admin
            .admin_audit_read(&AuditReadParams {
                after_seq: Some(0),
                limit: Some(500),
                asset_id: None,
                session_id: None,
                command: None,
                result: None,
            })
            .expect("audit.read")
            .events
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if let Some(proc) = self.proc.take() {
            proc.stop();
        }
    }
}

#[test]
fn approval_request_reuse_policy_limits_and_state_machine() {
    let mut ws = Workspace::start();
    // Default policy from schema v14.
    let policy = ws.admin.admin_approval_policy_get().expect("policy.get");
    assert_eq!(policy.bulk_delete_threshold, 10);
    assert_eq!(policy.approval_ttl_seconds, 3600);
    assert!(policy.restricted_field_approval);
    assert_eq!(policy.max_pending_per_session, 20);
    assert!(policy.updated_at.is_none());

    // Range/type validation and idempotent identical set.
    for (patch, field, reason) in [
        (
            json!({"bulk_delete_threshold": 1001}),
            "bulk_delete_threshold",
            "out_of_range",
        ),
        (
            json!({"approval_ttl_seconds": 59}),
            "approval_ttl_seconds",
            "out_of_range",
        ),
        (
            json!({"approval_ttl_seconds": "1h"}),
            "approval_ttl_seconds",
            "invalid_type",
        ),
        (
            json!({"max_pending_per_session": 0}),
            "max_pending_per_session",
            "out_of_range",
        ),
        (
            json!({"restricted_field_approval": "yes"}),
            "restricted_field_approval",
            "invalid_type",
        ),
    ] {
        let error = expect_api_error(
            ws.admin
                .call_value("admin.approval.policy.set", patch, None),
        );
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.details["field"], json!(field));
        assert_eq!(error.details["reason"], json!(reason));
    }
    let updated = ws
        .admin
        .admin_approval_policy_set(
            &ApprovalPolicySetParams {
                bulk_delete_threshold: Some(2),
                approval_ttl_seconds: Some(120),
                restricted_field_approval: Some(true),
                max_pending_per_session: Some(1),
            },
            Some("policy-set-1"),
        )
        .expect("policy set");
    assert_eq!(updated.bulk_delete_threshold, 2);
    assert_eq!(updated.approval_ttl_seconds, 120);
    assert_eq!(updated.max_pending_per_session, 1);
    let updated_at = updated.updated_at.clone().expect("updated_at");
    let replay = ws
        .admin
        .admin_approval_policy_set(
            &ApprovalPolicySetParams {
                bulk_delete_threshold: Some(2),
                approval_ttl_seconds: Some(120),
                restricted_field_approval: Some(true),
                max_pending_per_session: Some(1),
            },
            Some("policy-set-1"),
        )
        .expect("policy replay");
    assert_eq!(replay.updated_at.as_deref(), Some(updated_at.as_str()));
    let same = ws
        .admin
        .admin_approval_policy_set(
            &ApprovalPolicySetParams {
                bulk_delete_threshold: Some(2),
                approval_ttl_seconds: None,
                restricted_field_approval: None,
                max_pending_per_session: None,
            },
            None,
        )
        .expect("same policy");
    assert_eq!(same.updated_at.as_deref(), Some(updated_at.as_str()));

    let session = ws.issue("approval-a", CapabilityTier::ReadOnly);
    let session_id = session.session.session_id.clone();
    let mut data = ws.data_client(&session.token);
    let params = json!({"session_id": session_id, "tier": "metadata_write"});
    let created = data
        .approval_request(
            &ApprovalRequestParams {
                action: "session.set_tier".to_string(),
                params: params.clone(),
                target_session_id: None,
            },
            Some("req-1"),
        )
        .expect("approval request");
    assert_eq!(created.status, ApprovalStatus::Pending);
    assert_eq!(created.requester.kind, ApprovalRequesterKind::Ai);
    assert_eq!(created.requester.principal_id, "approval-a");
    assert_eq!(
        created.requester.session_id.as_deref(),
        Some(session_id.as_str())
    );
    assert_eq!(
        created.target_session_id.as_deref(),
        Some(session_id.as_str())
    );
    assert_eq!(
        created.params,
        json!({"session_id": session_id, "tier": "metadata_write"})
    );
    assert_eq!(created.payload_digest.len(), 64);
    assert_eq!(created.preview_digest.len(), 64);
    assert_eq!(created.expires_at, "2026-12-19T10:02:00Z");
    let approval_id = created.approval_id.clone();

    // Reuse returns the same ID even with a new idempotency key.
    let reused = data
        .approval_request(
            &ApprovalRequestParams {
                action: "session.set_tier".to_string(),
                params: params.clone(),
                target_session_id: None,
            },
            None,
        )
        .expect("approval reuse");
    assert_eq!(reused.approval_id, approval_id);

    // Pending limit (max=1) for a different payload.
    let limit_error = expect_api_error(data.approval_request(
        &ApprovalRequestParams {
            action: "session.set_tier".to_string(),
            params: json!({"session_id": session_id, "tier": "full_content_write"}),
            target_session_id: None,
        },
        None,
    ));
    assert_eq!(limit_error.code, ErrorCode::Conflict);
    assert_eq!(
        limit_error.details["reason"],
        json!("approval_pending_limit")
    );
    assert_eq!(limit_error.details["max_pending"], json!(1));

    // Admin-only isolation: data sessions cannot call any admin.approval.*.
    for method in [
        "admin.approval.policy.get",
        "admin.approval.policy.set",
        "admin.approval.list",
        "admin.approval.get",
        "admin.approval.decide",
        "admin.approval.execute",
        "admin.approval.revoke",
    ] {
        let error = expect_api_error(data.call_value(method, json!({}), None));
        assert_eq!(error.code, ErrorCode::CapabilityRequired, "{method}");
        assert_eq!(
            error.details["required_channel"],
            json!("admin"),
            "{method}"
        );
        assert_eq!(error.details["method"], json!(method), "{method}");
    }

    // Admin list/get and filtering.
    let list = ws
        .admin
        .admin_approval_list(&ApprovalListParams {
            status: Some(ApprovalStatus::Pending),
            action: Some("session.set_tier".to_string()),
            session_id: Some(session_id.clone()),
            limit: Some(50),
            cursor: None,
        })
        .expect("list");
    assert_eq!(list.approvals.len(), 1);
    assert_eq!(list.approvals[0].approval_id, approval_id);
    assert!(!list.has_more);
    let unknown = ws.admin.admin_approval_get(&ApprovalGetParams {
        approval_id: uuid::Uuid::new_v4().to_string(),
    });
    let unknown_error = expect_api_error(unknown);
    assert_eq!(unknown_error.code, ErrorCode::NotFound);
    assert!(unknown_error.details.is_empty());

    // Deny and idempotent repeat.
    let decided = ws
        .admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: approval_id.clone(),
                decision: ApprovalDecision::Deny,
                reason: Some("not now".to_string()),
            },
            Some("decide-1"),
        )
        .expect("deny");
    assert_eq!(decided.status, ApprovalStatus::Denied);
    assert_eq!(decided.decision_reason.as_deref(), Some("not now"));
    assert!(decided.decided_by.is_some());
    let repeated = ws
        .admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: approval_id.clone(),
                decision: ApprovalDecision::Deny,
                reason: Some("ignored".to_string()),
            },
            None,
        )
        .expect("deny repeat");
    assert_eq!(repeated.status, ApprovalStatus::Denied);
    assert_eq!(repeated.decision_reason.as_deref(), Some("not now"));
    let opposite = expect_api_error(ws.admin.admin_approval_decide(
        &ApprovalDecideParams {
            approval_id: approval_id.clone(),
            decision: ApprovalDecision::Approve,
            reason: None,
        },
        None,
    ));
    assert_eq!(opposite.code, ErrorCode::Conflict);
    assert_eq!(
        opposite.details["reason"],
        json!("approval_already_decided")
    );
    assert_eq!(opposite.details["status"], json!("denied"));
    let revoke_denied = expect_api_error(ws.admin.admin_approval_revoke(
        &ApprovalRevokeParams {
            approval_id: approval_id.clone(),
            reason: None,
        },
        None,
    ));
    assert_eq!(
        revoke_denied.details["reason"],
        json!("approval_not_approved")
    );

    // Approve a fresh request, revoke it, then execute is rejected and
    // revoke idempotent.
    let second = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: approval_id.clone(),
        })
        .expect("get denied");
    assert_eq!(second.status, ApprovalStatus::Denied);
    // Raise pending limit and create a new request through a fresh session.
    ws.admin
        .admin_approval_policy_set(
            &ApprovalPolicySetParams {
                max_pending_per_session: Some(5),
                ..ApprovalPolicySetParams::default()
            },
            None,
        )
        .expect("raise limit");
    let third = data
        .approval_request(
            &ApprovalRequestParams {
                action: "session.set_tier".to_string(),
                params: json!({"session_id": session_id, "tier": "metadata_write"}),
                target_session_id: None,
            },
            None,
        )
        .expect("new request after deny");
    assert_ne!(third.approval_id, approval_id);
    assert_eq!(third.status, ApprovalStatus::Pending);
    let no_approve_execute = expect_api_error(ws.admin.admin_approval_execute(
        &ApprovalExecuteParams {
            approval_id: third.approval_id.clone(),
        },
        None,
    ));
    assert_eq!(no_approve_execute.code, ErrorCode::Conflict);
    assert_eq!(
        no_approve_execute.details["reason"],
        json!("approval_pending")
    );
    let approved = ws
        .admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: third.approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve");
    assert_eq!(approved.status, ApprovalStatus::Approved);
    let revoked = ws
        .admin
        .admin_approval_revoke(
            &ApprovalRevokeParams {
                approval_id: third.approval_id.clone(),
                reason: Some("changed mind".to_string()),
            },
            Some("revoke-1"),
        )
        .expect("revoke");
    assert_eq!(revoked.status, ApprovalStatus::Revoked);
    assert_eq!(revoked.revoked_reason.as_deref(), Some("changed mind"));
    let revoked_again = ws
        .admin
        .admin_approval_revoke(
            &ApprovalRevokeParams {
                approval_id: third.approval_id.clone(),
                reason: None,
            },
            None,
        )
        .expect("revoke repeat");
    assert_eq!(revoked_again.status, ApprovalStatus::Revoked);
    let execute_revoked = expect_api_error(ws.admin.admin_approval_execute(
        &ApprovalExecuteParams {
            approval_id: third.approval_id.clone(),
        },
        None,
    ));
    assert_eq!(
        execute_revoked.details["reason"],
        json!("approval_not_approved")
    );
    assert_eq!(execute_revoked.details["status"], json!("revoked"));

    // Audit and events exist for request/decision/revoke.
    let events = ws.events();
    assert!(
        events
            .iter()
            .any(|event| event.event_type == "approval.requested"
                && event.data["approval_id"] == json!(approval_id))
    );
    assert!(
        events
            .iter()
            .any(|event| event.event_type == "approval.decided")
    );
    assert!(
        events
            .iter()
            .any(|event| event.event_type == "approval.revoked")
    );
    let audits = ws.audit();
    assert!(
        audits
            .iter()
            .any(|entry| entry.command == "approval.request")
    );
    assert!(
        audits
            .iter()
            .any(|entry| entry.command == "admin.approval.decide")
    );
    assert!(
        audits
            .iter()
            .any(|entry| entry.command == "admin.approval.revoke")
    );
}

#[test]
fn capability_rejection_creates_reusable_tier_approval_and_retry_works() {
    let mut ws = Workspace::start();
    let assets = ws.import_static_assets(2);
    let session = ws.issue("tier-agent", CapabilityTier::ReadOnly);
    let session_id = session.session.session_id.clone();
    let mut data = ws.data_client(&session.token);
    let params = LifecycleBatchParams {
        dry_run: None,
        approval_id: None,
        items: vec![LifecycleItemRequest {
            asset_id: assets[0].0.clone(),
            expected_version: None,
            placement: None,
        }],
    };
    let error = expect_api_error(data.assets_trash(&params, None));
    assert_eq!(error.code, ErrorCode::CapabilityRequired);
    assert_eq!(error.details["required_tier"], json!("full_content_write"));
    assert_eq!(error.details["present_tier"], json!("read_only"));
    assert_eq!(error.details["method"], json!("assets.trash"));
    assert_eq!(error.details["reason"], json!("approval_required"));
    assert_eq!(error.details["approval_required"], json!(true));
    assert_eq!(error.details["approval_action"], json!("session.set_tier"));
    let approval_id = error.details["approval_id"]
        .as_str()
        .expect("approval id")
        .to_string();
    assert!(error.details["expires_at"].is_string());

    // Rejection repeats reuse the same pending approval.
    let again = expect_api_error(data.assets_trash(&params, None));
    assert_eq!(again.details["approval_id"], json!(approval_id));
    let list = ws
        .admin
        .admin_approval_list(&ApprovalListParams {
            action: Some("session.set_tier".to_string()),
            session_id: Some(session_id.clone()),
            ..ApprovalListParams::default()
        })
        .expect("list tier approvals");
    assert_eq!(list.approvals.len(), 1);

    // Data session cannot approve or execute.
    for method in ["admin.approval.decide", "admin.approval.execute"] {
        let denied = expect_api_error(data.call_value(
            method,
            json!({"approval_id": approval_id, "decision": "approve"}),
            None,
        ));
        assert_eq!(denied.code, ErrorCode::CapabilityRequired);
    }
    let approved = ws
        .admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve");
    assert_eq!(approved.status, ApprovalStatus::Approved);
    let executed = ws
        .admin
        .admin_approval_execute(
            &ApprovalExecuteParams {
                approval_id: approval_id.clone(),
            },
            Some("exec-tier-1"),
        )
        .expect("execute tier");
    assert_eq!(executed.status, ApprovalStatus::Consumed);
    assert_eq!(executed.action, "session.set_tier");
    let session_result: SessionResult =
        serde_json::from_value(executed.result.clone()).expect("session result");
    assert_eq!(
        session_result.session.tier,
        CapabilityTier::FullContentWrite
    );
    let view = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: approval_id.clone(),
        })
        .expect("get consumed");
    assert_eq!(view.status, ApprovalStatus::Consumed);
    assert!(view.executed_at.is_some());
    assert!(view.execution_result.is_some());

    // Execute idempotency replay returns the same result; a new key conflicts.
    let replay = ws
        .admin
        .admin_approval_execute(
            &ApprovalExecuteParams {
                approval_id: approval_id.clone(),
            },
            Some("exec-tier-1"),
        )
        .expect("execute replay");
    assert_eq!(replay.executed_at, executed.executed_at);
    assert_eq!(replay.result, executed.result);
    let repeat = expect_api_error(ws.admin.admin_approval_execute(
        &ApprovalExecuteParams {
            approval_id: approval_id.clone(),
        },
        None,
    ));
    assert_eq!(repeat.details["reason"], json!("approval_not_approved"));
    assert_eq!(repeat.details["status"], json!("consumed"));

    // Original request now succeeds without approval_id.
    let retried = data.assets_trash(&params, None).expect("retry after tier");
    assert_eq!(retried.status, BatchStatus::Succeeded);
    assert_eq!(retried.items[0].status, LifecycleItemStatus::Trashed);

    // Audit/event integration for executed action.
    let audits = ws.audit();
    assert!(audits.iter().any(|entry| {
        entry.command == "admin.session.set_tier"
            && entry.detail.get("approval_id") == Some(&json!(approval_id))
    }));
    let events = ws.events();
    assert!(events.iter().any(|event| {
        event.event_type == "approval.executed" && event.data["approval_id"] == json!(approval_id)
    }));
}

#[test]
fn output_root_approvals_and_export_grant_flow() {
    let mut ws = Workspace::start();
    let assets = ws.import_static_assets(1);
    let root_dir = ws.temp_path("output-root");
    fs::create_dir_all(&root_dir).expect("output dir");
    let root = ws
        .admin
        .admin_output_root_add(
            &AddOutputRootParams {
                path: root_dir.to_string_lossy().into_owned(),
                label: Some("out".to_string()),
            },
            None,
        )
        .expect("add output root")
        .root;

    let session = ws.issue("export-agent", CapabilityTier::FullContentWrite);
    let session_id = session.session.session_id.clone();
    let mut data = ws.data_client(&session.token);
    let export_params = ExportParams {
        root_id: Some(root.root_id.clone()),
        relative_dir: Some("batch-one".to_string()),
        spec: None,
        items: vec![ExportItemRequest {
            asset_id: assets[0].0.clone(),
            version_id: None,
        }],
    };
    let error = expect_api_error(data.assets_export(&export_params, None));
    assert_eq!(error.code, ErrorCode::OutOfScope);
    assert_eq!(error.details["reason"], json!("output_root_not_granted"));
    assert_eq!(error.details["approval_required"], json!(true));
    assert_eq!(
        error.details["approval_action"],
        json!("session.grant_output_root")
    );
    let grant_approval_id = error.details["approval_id"]
        .as_str()
        .expect("grant approval id")
        .to_string();
    assert!(error.details["expires_at"].is_string());

    let retry_error = expect_api_error(data.assets_export(&export_params, None));
    assert_eq!(retry_error.details["approval_id"], json!(grant_approval_id));
    let view = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: grant_approval_id.clone(),
        })
        .expect("get grant approval");
    assert_eq!(view.action, "session.grant_output_root");
    assert_eq!(view.status, ApprovalStatus::Pending);
    assert_eq!(
        view.params,
        json!({"session_id": session_id, "root_id": root.root_id})
    );
    assert_eq!(view.requester.kind, ApprovalRequesterKind::Ai);
    assert_eq!(view.target_session_id.as_deref(), Some(session_id.as_str()));

    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: grant_approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve grant");
    let executed = ws
        .admin
        .admin_approval_execute(
            &ApprovalExecuteParams {
                approval_id: grant_approval_id.clone(),
            },
            None,
        )
        .expect("execute grant");
    let scope: OutputScopeResult = serde_json::from_value(executed.result).expect("scope result");
    assert_eq!(scope.session_id, session_id);
    assert_eq!(scope.output_root_ids, vec![root.root_id.clone()]);
    let retried = data
        .assets_export(&export_params, None)
        .expect("export after grant");
    assert_eq!(retried.status, JobStatus::Queued);
    assert_eq!(retried.root_id, root.root_id);

    // No authorized root and omitted root_id => no approval fields.
    let other = ws.issue("export-other", CapabilityTier::FullContentWrite);
    let mut other_data = ws.data_client(&other.token);
    let omitted = ExportParams {
        root_id: None,
        relative_dir: None,
        spec: None,
        items: vec![ExportItemRequest {
            asset_id: assets[0].0.clone(),
            version_id: None,
        }],
    };
    let error = expect_api_error(other_data.assets_export(&omitted, None));
    assert_eq!(error.details["reason"], json!("output_root_not_granted"));
    assert!(!error.details.contains_key("approval_required"));
    let unknown_root = ExportParams {
        root_id: Some(uuid::Uuid::new_v4().to_string()),
        ..omitted.clone()
    };
    let error = expect_api_error(other_data.assets_export(&unknown_root, None));
    assert_eq!(error.details["reason"], json!("output_root_not_authorized"));
    assert!(!error.details.contains_key("approval_required"));

    // Revoke output root via approval.request from the owning session.
    let revoke_view = data
        .approval_request(
            &ApprovalRequestParams {
                action: "session.revoke_output_root".to_string(),
                params: json!({"session_id": session_id, "root_id": root.root_id}),
                target_session_id: None,
            },
            None,
        )
        .expect("revoke scope approval");
    assert_eq!(revoke_view.action, "session.revoke_output_root");
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: revoke_view.approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve revoke");
    let executed = ws
        .admin
        .admin_approval_execute(
            &ApprovalExecuteParams {
                approval_id: revoke_view.approval_id.clone(),
            },
            None,
        )
        .expect("execute revoke");
    let scope: OutputScopeResult =
        serde_json::from_value(executed.result).expect("revoke scope result");
    assert!(scope.output_root_ids.is_empty());

    // Admin-only actions: data requester gets capability_required; admin can
    // request and execute output_root.add/remove.
    let denied_action = expect_api_error(other_data.approval_request(
        &ApprovalRequestParams {
            action: "output_root.add".to_string(),
            params: json!({"path": root_dir.to_string_lossy()}),
            target_session_id: None,
        },
        None,
    ));
    assert_eq!(denied_action.code, ErrorCode::CapabilityRequired);
    assert_eq!(denied_action.details["required_channel"], json!("admin"));
    assert_eq!(denied_action.details["action"], json!("output_root.add"));

    let new_root_dir = ws.temp_path("second-root");
    fs::create_dir_all(&new_root_dir).expect("second root dir");
    let add_view = ws
        .admin
        .approval_request(
            &ApprovalRequestParams {
                action: "output_root.add".to_string(),
                params: json!({"path": new_root_dir.to_string_lossy(), "label": "second"}),
                target_session_id: None,
            },
            None,
        )
        .expect("admin add root approval");
    assert_eq!(add_view.requester.kind, ApprovalRequesterKind::Admin);
    assert_eq!(
        add_view.params["path"],
        json!(
            fs::canonicalize(new_root_dir.to_string_lossy().as_ref())
                .expect("canonical")
                .to_string_lossy()
        )
    );
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: add_view.approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve add root");
    let executed = ws
        .admin
        .admin_approval_execute(
            &ApprovalExecuteParams {
                approval_id: add_view.approval_id.clone(),
            },
            None,
        )
        .expect("execute add root");
    let added: AddOutputRootResult =
        serde_json::from_value(executed.result).expect("add root result");
    assert_eq!(added.root.label.as_deref(), Some("second"));
    let remove_view = ws
        .admin
        .approval_request(
            &ApprovalRequestParams {
                action: "output_root.remove".to_string(),
                params: json!({"root_id": added.root.root_id}),
                target_session_id: None,
            },
            None,
        )
        .expect("admin remove root approval");
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: remove_view.approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve remove root");
    let executed = ws
        .admin
        .admin_approval_execute(
            &ApprovalExecuteParams {
                approval_id: remove_view.approval_id,
            },
            None,
        )
        .expect("execute remove root");
    let removed: RemoveOutputRootResult =
        serde_json::from_value(executed.result).expect("remove root result");
    assert!(removed.removed);

    // Admin cannot request approval for actions it executes directly.
    let admin_not_required = expect_api_error(ws.admin.approval_request(
        &ApprovalRequestParams {
            action: "assets.trash".to_string(),
            params: json!({"items": [{"asset_id": assets[0].0}]}),
            target_session_id: None,
        },
        None,
    ));
    assert_eq!(admin_not_required.code, ErrorCode::InvalidRequest);
    assert_eq!(
        admin_not_required.details["reason"],
        json!("approval_not_required")
    );
}

#[test]
fn retention_purge_and_restricted_metadata_approvals() {
    let mut ws = Workspace::start();
    let assets = ws.import_static_assets(2);
    let purge_asset = assets[0].0.clone();
    let purge_view = ws
        .admin
        .approval_request(
            &ApprovalRequestParams {
                action: "admin.retention.purge".to_string(),
                params: json!({"items": [{"asset_id": purge_asset}]}),
                target_session_id: None,
            },
            None,
        )
        .expect("purge approval request");
    assert_eq!(purge_view.action, "admin.retention.purge");
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: purge_view.approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve purge");
    let executed = ws
        .admin
        .admin_approval_execute(
            &ApprovalExecuteParams {
                approval_id: purge_view.approval_id.clone(),
            },
            None,
        )
        .expect("execute purge");
    let result: PurgeBatchResult = serde_json::from_value(executed.result).expect("purge result");
    assert_eq!(result.status, BatchStatus::Succeeded);
    assert_eq!(result.items[0].status, PurgeItemStatus::Purged);
    let audits = ws.audit();
    assert!(audits.iter().any(|entry| {
        entry.command == "admin.retention.purge"
            && entry.detail.get("approval_id") == Some(&json!(purge_view.approval_id))
    }));
    let gone = ws.admin.assets_get(&AssetsGetParams {
        items: vec![AssetGetRequest {
            asset_id: purge_asset,
            version_id: None,
        }],
        include_suggestions: None,
    });
    let gone = gone.expect("assets.get");
    assert!(!gone.items[0].ok);
    assert_eq!(
        gone.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );

    // Restricted metadata: notes restricted to human sessions.
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "notes".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![FieldSourceKind::Human]),
            },
            None,
        )
        .expect("restrict notes");
    let metadata_asset = assets[1].0.clone();
    let session = ws.issue("meta-agent", CapabilityTier::MetadataWrite);
    let session_id = session.session.session_id.clone();
    let mut data = ws.data_client(&session.token);
    let patch_params = json!({
        "items": [{
            "asset_id": metadata_asset,
            "expected_metadata_revision": 1,
            "patch": {"notes": "AI 备注"}
        }]
    });
    let denied = data
        .call_value("assets.update_metadata", patch_params.clone(), None)
        .expect("update metadata");
    let item_error = &denied["items"][0]["error"];
    assert_eq!(item_error["code"], json!("out_of_scope"));
    assert_eq!(item_error["details"]["reason"], json!("field_restricted"));
    assert_eq!(item_error["details"]["allowed_kinds"], json!(["human"]));
    assert_eq!(item_error["details"]["approval_required"], json!(true));
    assert_eq!(
        item_error["details"]["approval_action"],
        json!("assets.update_metadata")
    );
    let approval_id = item_error["details"]["approval_id"]
        .as_str()
        .expect("metadata approval id")
        .to_string();
    assert!(item_error["details"]["expires_at"].is_string());

    // Repeat reuses the same pending approval; dry_run never creates/attaches.
    let denied_again = data
        .call_value("assets.update_metadata", patch_params.clone(), None)
        .expect("update metadata again");
    assert_eq!(
        denied_again["items"][0]["error"]["details"]["approval_id"],
        json!(approval_id)
    );
    let dry = data
        .call_value(
            "assets.update_metadata",
            json!({
                "dry_run": true,
                "items": [{
                    "asset_id": metadata_asset,
                    "expected_metadata_revision": 1,
                    "patch": {"notes": "dry"}
                }]
            }),
            None,
        )
        .expect("dry update");
    assert_eq!(dry["items"][0]["ok"], json!(false));
    assert_eq!(
        dry["items"][0]["error"]["details"]["reason"],
        json!("field_restricted")
    );
    assert!(
        dry["items"][0]["error"]["details"]
            .get("approval_required")
            .is_none()
    );
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve metadata approval");

    // Revision changes after request => preview mismatch, no write.
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: metadata_asset.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        title: Some("管理员改标题".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("admin title update");
    let mismatch = expect_api_error(data.call_value(
        "assets.update_metadata",
        {
            let mut params = patch_params.clone();
            params["approval_id"] = json!(approval_id);
            params["items"][0]["expected_metadata_revision"] = json!(1);
            params
        },
        None,
    ));
    assert_eq!(mismatch.code, ErrorCode::Conflict);
    assert_eq!(
        mismatch.details["reason"],
        json!("approval_preview_mismatch")
    );
    let still_approved = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: approval_id.clone(),
        })
        .expect("get approval");
    assert_eq!(still_approved.status, ApprovalStatus::Approved);

    // Fresh approval at revision 2 succeeds with approval_id bound to the
    // single item.
    let second_denied = data
        .call_value(
            "assets.update_metadata",
            json!({
                "items": [{
                    "asset_id": metadata_asset,
                    "expected_metadata_revision": 2,
                    "patch": {"notes": "AI 备注"}
                }]
            }),
            None,
        )
        .expect("restricted update after rev2");
    let second_id = second_denied["items"][0]["error"]["details"]["approval_id"]
        .as_str()
        .expect("second approval id")
        .to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: second_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve metadata");
    let success = data
        .call_value(
            "assets.update_metadata",
            json!({
                "approval_id": second_id,
                "items": [{
                    "asset_id": metadata_asset,
                    "expected_metadata_revision": 2,
                    "patch": {"notes": "AI 备注"}
                }]
            }),
            Some("meta-retry-1"),
        )
        .expect("approved update metadata");
    assert_eq!(success["status"], json!("succeeded"));
    assert_eq!(success["items"][0]["status"], json!("updated"));
    assert_eq!(success["items"][0]["metadata_revision"], json!(3));
    let consumed = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: second_id.clone(),
        })
        .expect("get consumed metadata approval");
    assert_eq!(consumed.status, ApprovalStatus::Consumed);
    assert_eq!(
        consumed.execution_result,
        Some(json!({
            "status": "succeeded",
            "success_count": 1,
            "failure_count": 0
        }))
    );
    let audits = ws.audit();
    assert!(audits.iter().any(|entry| {
        entry.command == "assets.update_metadata"
            && entry.detail.get("approval_id") == Some(&json!(second_id))
    }));
    // Same idempotency key replays despite the consumed approval.
    let replay = data
        .call_value(
            "assets.update_metadata",
            json!({
                "approval_id": consumed.approval_id,
                "items": [{
                    "asset_id": metadata_asset,
                    "expected_metadata_revision": 2,
                    "patch": {"notes": "AI 备注"}
                }]
            }),
            Some("meta-retry-1"),
        )
        .expect("metadata replay");
    assert_eq!(replay, success);

    // Extra/changed item parameters on retry are rejected.
    let mismatch_params = expect_api_error(data.call_value(
        "assets.update_metadata",
        json!({
            "approval_id": consumed.approval_id,
            "items": [{
                "asset_id": metadata_asset,
                "expected_metadata_revision": 3,
                "patch": {"notes": "changed"}
            }]
        }),
        None,
    ));
    assert_eq!(
        mismatch_params.details["reason"],
        json!("approval_payload_mismatch")
    );

    // Human value protection still applies on approved retry.
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: metadata_asset.clone(),
                    expected_metadata_revision: 3,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        notes: Some("人工备注".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("admin notes update");
    let protected_denied = data
        .call_value(
            "assets.update_metadata",
            json!({
                "items": [{
                    "asset_id": metadata_asset,
                    "expected_metadata_revision": 4,
                    "patch": {"notes": "AI 覆盖"}
                }]
            }),
            None,
        )
        .expect("protected restricted update");
    let protected_id = protected_denied["items"][0]["error"]["details"]["approval_id"]
        .as_str()
        .expect("protected approval id")
        .to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: protected_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve protected");
    let protected_result = data
        .call_value(
            "assets.update_metadata",
            json!({
                "approval_id": protected_id,
                "items": [{
                    "asset_id": metadata_asset,
                    "expected_metadata_revision": 4,
                    "patch": {"notes": "AI 覆盖"}
                }]
            }),
            None,
        )
        .expect("protected retry");
    assert_eq!(protected_result["items"][0]["ok"], json!(false));
    assert_eq!(
        protected_result["items"][0]["error"]["details"]["reason"],
        json!("human_value_protected")
    );

    // Other restricted fields are not allowed by a bound approval.
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "title".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![FieldSourceKind::Human]),
            },
            None,
        )
        .expect("restrict title");
    let current_revision = ws.get_asset(&metadata_asset).metadata_revision;
    let title_denied = data
        .call_value(
            "assets.update_metadata",
            json!({
                "items": [{
                    "asset_id": metadata_asset,
                    "expected_metadata_revision": current_revision,
                    "patch": {"notes": "新的备注"}
                }]
            }),
            None,
        )
        .expect("restricted notes update");
    let notes_id = title_denied["items"][0]["error"]["details"]["approval_id"]
        .as_str()
        .expect("notes approval id")
        .to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: notes_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve notes");
    let extra_field = expect_api_error(data.call_value(
        "assets.update_metadata",
        json!({
            "approval_id": notes_id,
            "items": [{
                "asset_id": metadata_asset,
                "expected_metadata_revision": current_revision,
                "patch": {"notes": "新的备注", "title": "越权标题"}
            }]
        }),
        None,
    ));
    assert_eq!(
        extra_field.details["reason"],
        json!("approval_payload_mismatch")
    );

    // Revert metadata restricted-field approval flow.
    let fresh = ws.import_static_assets(1);
    let revert_id = fresh[0].0.clone();
    // Make title open temporarily so an AI revision exists without approval,
    // then restrict it to human sessions.
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "title".to_string(),
                mode: FieldPolicyMode::Open,
                allowed_kinds: None,
            },
            None,
        )
        .expect("open title");
    let ai_title = data
        .call_value(
            "assets.update_metadata",
            json!({
                "items": [{
                    "asset_id": revert_id,
                    "expected_metadata_revision": 1,
                    "patch": {"title": "AI改标题"}
                }]
            }),
            None,
        )
        .expect("ai title update");
    assert_eq!(ai_title["items"][0]["status"], json!("updated"));
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "title".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![FieldSourceKind::Human]),
            },
            None,
        )
        .expect("restrict title");
    let revert_denied = data
        .call_value(
            "assets.revert_metadata",
            json!({
                "items": [{
                    "asset_id": revert_id,
                    "expected_metadata_revision": 2,
                    "to_revision": 1,
                    "fields": ["title"]
                }]
            }),
            None,
        )
        .expect("restricted revert");
    let revert_error = &revert_denied["items"][0]["error"];
    assert_eq!(revert_error["details"]["reason"], json!("field_restricted"));
    assert_eq!(
        revert_error["details"]["approval_action"],
        json!("assets.revert_metadata")
    );
    let revert_approval = revert_error["details"]["approval_id"]
        .as_str()
        .expect("revert approval id")
        .to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: revert_approval.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve revert");
    // State change after approval => preview mismatch, no write.
    ws.admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                dry_run: None,
                atomic: None,
                approval_id: None,
                items: vec![UpdateMetadataItem {
                    asset_id: revert_id.clone(),
                    expected_metadata_revision: 2,
                    expected_version: None,
                    mode: None,
                    patch: MetadataPatch {
                        summary: Some("再改摘要".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("summary update 2");
    let revert_mismatch = expect_api_error(data.call_value(
        "assets.revert_metadata",
        json!({
            "approval_id": revert_approval,
            "items": [{
                "asset_id": revert_id,
                "expected_metadata_revision": 2,
                "to_revision": 1,
                "fields": ["title"]
            }]
        }),
        None,
    ));
    assert_eq!(
        revert_mismatch.details["reason"],
        json!("approval_preview_mismatch")
    );
    // Fresh revert approval at revision 3 succeeds and consumes the approval.
    let revert_again = data
        .call_value(
            "assets.revert_metadata",
            json!({
                "items": [{
                    "asset_id": revert_id,
                    "expected_metadata_revision": 3,
                    "to_revision": 1,
                    "fields": ["title"]
                }]
            }),
            None,
        )
        .expect("revert after rev3");
    let revert_id2 = revert_again["items"][0]["error"]["details"]["approval_id"]
        .as_str()
        .expect("second revert approval")
        .to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: revert_id2.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve revert 2");
    let revert_success = data
        .call_value(
            "assets.revert_metadata",
            json!({
                "approval_id": revert_id2,
                "items": [{
                    "asset_id": revert_id,
                    "expected_metadata_revision": 3,
                    "to_revision": 1,
                    "fields": ["title"]
                }]
            }),
            Some("revert-retry-1"),
        )
        .expect("approved revert");
    assert_eq!(revert_success["status"], json!("succeeded"));
    assert_eq!(revert_success["items"][0]["status"], json!("updated"));
    assert_eq!(revert_success["items"][0]["metadata_revision"], json!(4));
    let _ = session_id;
}

#[test]
fn bulk_trash_threshold_dry_run_review_and_bound_retry() {
    let mut ws = Workspace::start();
    let assets = ws.import_static_assets(4);
    ws.admin
        .admin_approval_policy_set(
            &ApprovalPolicySetParams {
                bulk_delete_threshold: Some(2),
                approval_ttl_seconds: Some(300),
                restricted_field_approval: Some(true),
                max_pending_per_session: Some(10),
            },
            None,
        )
        .expect("policy set");
    let session = ws.issue("trash-agent", CapabilityTier::FullContentWrite);
    let mut data = ws.data_client(&session.token);
    let items = vec![
        LifecycleItemRequest {
            asset_id: assets[0].0.clone(),
            expected_version: Some(assets[0].1.clone()),
            placement: None,
        },
        LifecycleItemRequest {
            asset_id: assets[1].0.clone(),
            expected_version: None,
            placement: None,
        },
        LifecycleItemRequest {
            asset_id: assets[2].0.clone(),
            expected_version: None,
            placement: None,
        },
    ];
    // Dry run over threshold reports mutation style approval fields but
    // creates no approval or audit event.
    let dry = data
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: Some(true),
                approval_id: None,
                items: items.clone(),
            },
            None,
        )
        .expect("dry trash");
    assert_eq!(dry.status, BatchStatus::Succeeded);
    assert_eq!(dry.approval_required, Some(true));
    assert_eq!(dry.approval_action.as_deref(), Some("assets.trash"));
    assert_eq!(dry.policy.as_deref(), Some("bulk_delete_threshold"));
    assert_eq!(dry.threshold, Some(2));
    assert_eq!(dry.planned_changes, Some(3));
    assert!(dry.preview_digest.is_some());
    let no_approvals = ws
        .admin
        .admin_approval_list(&ApprovalListParams {
            action: Some("assets.trash".to_string()),
            ..ApprovalListParams::default()
        })
        .expect("no approvals");
    assert!(no_approvals.approvals.is_empty());

    // Duplicate entries are counted once; below threshold has no hint.
    let duplicate_dry = data
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: Some(true),
                approval_id: None,
                items: vec![
                    LifecycleItemRequest {
                        asset_id: assets[0].0.clone(),
                        expected_version: None,
                        placement: None,
                    },
                    LifecycleItemRequest {
                        asset_id: assets[0].0.clone(),
                        expected_version: None,
                        placement: None,
                    },
                    LifecycleItemRequest {
                        asset_id: assets[0].0.clone(),
                        expected_version: None,
                        placement: None,
                    },
                ],
            },
            None,
        )
        .expect("duplicate dry");
    assert!(duplicate_dry.approval_required.is_none());

    // Formal over-threshold request is rejected with approval details.
    let error = expect_api_error(data.assets_trash(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: None,
            items: items.clone(),
        },
        None,
    ));
    assert_eq!(error.code, ErrorCode::OutOfScope);
    assert_eq!(error.details["reason"], json!("approval_required"));
    assert_eq!(error.details["policy"], json!("bulk_delete_threshold"));
    assert_eq!(error.details["threshold"], json!(2));
    assert_eq!(error.details["planned_changes"], json!(3));
    assert_eq!(error.details["approval_action"], json!("assets.trash"));
    assert_eq!(error.details["approval_required"], json!(true));
    let approval_id = error.details["approval_id"]
        .as_str()
        .expect("trash approval id")
        .to_string();
    assert!(error.details["expires_at"].is_string());
    assert!(error.details["preview_digest"].is_string());
    // No asset was trashed.
    for (asset_id, _) in &assets[..3] {
        assert_eq!(
            ws.get_asset(asset_id).lifecycle.status,
            LifecycleState::Active
        );
    }
    let view = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: approval_id.clone(),
        })
        .expect("get trash approval");
    assert_eq!(view.status, ApprovalStatus::Pending);
    assert_eq!(view.action, "assets.trash");
    assert_eq!(view.params["items"].as_array().unwrap().len(), 3);

    // Params/requester mismatches are rejected.
    let changed_items = vec![items[0].clone()];
    let mismatch = expect_api_error(data.assets_trash(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: Some(approval_id.clone()),
            items: changed_items,
        },
        None,
    ));
    assert_eq!(mismatch.code, ErrorCode::Conflict);
    assert_eq!(
        mismatch.details["reason"],
        json!("approval_payload_mismatch")
    );
    let other = ws.issue("trash-other", CapabilityTier::FullContentWrite);
    let mut other_data = ws.data_client(&other.token);
    let foreign = expect_api_error(other_data.assets_trash(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: Some(approval_id.clone()),
            items: items.clone(),
        },
        None,
    ));
    assert_eq!(foreign.code, ErrorCode::NotFound);
    assert!(foreign.details.is_empty());
    // Restore and dry_run reject approval_id at request level.
    let restore_error = expect_api_error(data.assets_restore(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: Some(approval_id.clone()),
            items: vec![LifecycleItemRequest {
                asset_id: assets[0].0.clone(),
                expected_version: None,
                placement: None,
            }],
        },
        None,
    ));
    assert_eq!(restore_error.code, ErrorCode::InvalidRequest);
    assert_eq!(restore_error.details["field"], json!("approval_id"));
    assert_eq!(restore_error.details["reason"], json!("field_not_allowed"));
    let dry_error = expect_api_error(data.assets_trash(
        &LifecycleBatchParams {
            dry_run: Some(true),
            approval_id: Some(approval_id.clone()),
            items: items.clone(),
        },
        None,
    ));
    assert_eq!(
        dry_error.details["reason"],
        json!("not_allowed_with_dry_run")
    );

    // Denied approval cannot be retried.
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: approval_id.clone(),
                decision: ApprovalDecision::Deny,
                reason: Some("no".to_string()),
            },
            None,
        )
        .expect("deny trash");
    let denied_retry = expect_api_error(data.assets_trash(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: Some(approval_id.clone()),
            items: items.clone(),
        },
        None,
    ));
    assert_eq!(
        denied_retry.details["reason"],
        json!("approval_not_approved")
    );
    assert_eq!(denied_retry.details["status"], json!("denied"));

    // New approval: mutate state before retry => preview mismatch, approval
    // stays approved, nothing written.
    let second = expect_api_error(data.assets_trash(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: None,
            items: items.clone(),
        },
        None,
    ));
    let second_id = second.details["approval_id"].as_str().unwrap().to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: second_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve trash");
    ws.admin
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: assets[2].0.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("admin direct trash");
    let preview_mismatch = expect_api_error(data.assets_trash(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: Some(second_id.clone()),
            items: items.clone(),
        },
        None,
    ));
    assert_eq!(
        preview_mismatch.details["reason"],
        json!("approval_preview_mismatch")
    );
    assert_eq!(
        ws.get_asset(&assets[0].0).lifecycle.status,
        LifecycleState::Active
    );
    let still = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: second_id.clone(),
        })
        .expect("get still approved");
    assert_eq!(still.status, ApprovalStatus::Approved);
    // Restore the mutated asset so the next bound request previews the
    // original state, then revoke the approved second approval.
    ws.admin
        .assets_restore(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: None,
                items: vec![LifecycleItemRequest {
                    asset_id: assets[2].0.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("admin restore");
    // Revoke the approved second approval and verify bound retry rejection.
    ws.admin
        .admin_approval_revoke(
            &ApprovalRevokeParams {
                approval_id: second_id.clone(),
                reason: None,
            },
            None,
        )
        .expect("revoke trash approval");
    let revoked_retry = expect_api_error(data.assets_trash(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: Some(second_id),
            items: items.clone(),
        },
        None,
    ));
    assert_eq!(
        revoked_retry.details["reason"],
        json!("approval_not_approved")
    );
    assert_eq!(revoked_retry.details["status"], json!("revoked"));

    // Fresh approval succeeds with idempotency replay.
    let third = expect_api_error(data.assets_trash(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: None,
            items: items.clone(),
        },
        None,
    ));
    let third_id = third.details["approval_id"].as_str().unwrap().to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: third_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve third");
    let retried = data
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: Some(third_id.clone()),
                items: items.clone(),
            },
            Some("trash-retry-1"),
        )
        .expect("bound trash retry");
    assert_eq!(retried.status, BatchStatus::Succeeded);
    assert_eq!(retried.items.len(), 3);
    assert!(retried.items.iter().all(|item| item.ok && item.changed));
    for (asset_id, _) in &assets[..3] {
        assert_eq!(
            ws.get_asset(asset_id).lifecycle.status,
            LifecycleState::Trashed
        );
    }
    let consumed = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: third_id.clone(),
        })
        .expect("get consumed trash");
    assert_eq!(consumed.status, ApprovalStatus::Consumed);
    assert_eq!(
        consumed.execution_result,
        Some(json!({
            "status": "succeeded",
            "success_count": 3,
            "failure_count": 0
        }))
    );
    let audits = ws.audit();
    assert!(audits.iter().any(|entry| {
        entry.command == "assets.trash" && entry.detail.get("approval_id") == Some(&json!(third_id))
    }));
    let replay = data
        .assets_trash(
            &LifecycleBatchParams {
                dry_run: None,
                approval_id: Some(third_id.clone()),
                items: items.clone(),
            },
            Some("trash-retry-1"),
        )
        .expect("trash replay");
    assert_eq!(replay, retried);
    let repeat = expect_api_error(data.assets_trash(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: Some(third_id),
            items,
        },
        None,
    ));
    assert_eq!(repeat.details["reason"], json!("approval_not_approved"));
    assert_eq!(repeat.details["status"], json!("consumed"));

    // approval.request action validation: below threshold rejects; above
    // threshold creates pending approval.
    let active_items = vec![LifecycleItemRequest {
        asset_id: assets[3].0.clone(),
        expected_version: None,
        placement: None,
    }];
    let below = expect_api_error(data.approval_request(
        &ApprovalRequestParams {
            action: "assets.trash".to_string(),
            params: json!({"items": [{"asset_id": assets[3].0}]}),
            target_session_id: None,
        },
        None,
    ));
    assert_eq!(below.code, ErrorCode::InvalidRequest);
    assert_eq!(below.details["reason"], json!("approval_not_required"));
    let _ = active_items;
}

#[test]
fn approvals_lazy_expire_with_clock_restart() {
    let mut ws = Workspace::start();
    let assets = ws.import_static_assets(1);
    ws.admin
        .admin_approval_policy_set(
            &ApprovalPolicySetParams {
                bulk_delete_threshold: Some(0),
                approval_ttl_seconds: Some(60),
                restricted_field_approval: Some(true),
                max_pending_per_session: Some(1),
            },
            None,
        )
        .expect("policy set");
    let session = ws.issue("expiry-agent", CapabilityTier::FullContentWrite);
    let session_id = session.session.session_id.clone();
    let mut data = ws.data_client(&session.token);
    let error = expect_api_error(data.assets_trash(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: None,
            items: vec![LifecycleItemRequest {
                asset_id: assets[0].0.clone(),
                expected_version: None,
                placement: None,
            }],
        },
        None,
    ));
    let approval_id = error.details["approval_id"].as_str().unwrap().to_string();
    assert_eq!(error.details["expires_at"], json!("2026-12-19T10:01:00Z"));
    let _ = session_id;

    // Restart with clock beyond expiry.
    ws.restart_at("2026-12-19T10:01:01Z");
    let mut data = ws.data_client(&session.token);
    let view = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: approval_id.clone(),
        })
        .expect("get expired");
    assert_eq!(view.status, ApprovalStatus::Expired);
    let expired_error = expect_api_error(ws.admin.admin_approval_decide(
        &ApprovalDecideParams {
            approval_id: approval_id.clone(),
            decision: ApprovalDecision::Approve,
            reason: None,
        },
        None,
    ));
    assert_eq!(expired_error.code, ErrorCode::Conflict);
    assert_eq!(expired_error.details["reason"], json!("approval_expired"));
    let execute_error = expect_api_error(ws.admin.admin_approval_execute(
        &ApprovalExecuteParams {
            approval_id: approval_id.clone(),
        },
        None,
    ));
    assert_eq!(execute_error.details["reason"], json!("approval_expired"));
    let revoke_error = expect_api_error(ws.admin.admin_approval_revoke(
        &ApprovalRevokeParams {
            approval_id: approval_id.clone(),
            reason: None,
        },
        None,
    ));
    assert_eq!(revoke_error.details["reason"], json!("approval_expired"));

    let events = ws.events();
    assert!(events.iter().any(|event| {
        event.event_type == "approval.expired"
            && event.data["approval_id"] == json!(approval_id)
            && event.data["action"] == json!("assets.trash")
    }));
    let audits = ws.audit();
    assert!(
        audits
            .iter()
            .any(|entry| entry.command == "approval.expire")
    );

    // Expired approval cannot be retried by the bound request either.
    let retry = expect_api_error(data.assets_trash(
        &LifecycleBatchParams {
            dry_run: None,
            approval_id: Some(approval_id.clone()),
            items: vec![LifecycleItemRequest {
                asset_id: assets[0].0.clone(),
                expected_version: None,
                placement: None,
            }],
        },
        None,
    ));
    assert_eq!(retry.details["reason"], json!("approval_expired"));
    let _ = (ws.clock.as_str(), view.expires_at);
}

#[test]
fn approval_execute_rejects_bound_actions_and_atomic_restricted_failure_creates_approval() {
    let mut ws = Workspace::start();
    let assets = ws.import_static_assets(2);
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "notes".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![FieldSourceKind::Human]),
            },
            None,
        )
        .expect("restrict notes");
    let session = ws.issue("atomic-agent", CapabilityTier::MetadataWrite);
    let mut data = ws.data_client(&session.token);

    // Policy disabled: restricted field fails without approval fields.
    ws.admin
        .admin_approval_policy_set(
            &ApprovalPolicySetParams {
                bulk_delete_threshold: None,
                approval_ttl_seconds: None,
                restricted_field_approval: Some(false),
                max_pending_per_session: None,
            },
            None,
        )
        .expect("disable field approval");
    let disabled = data
        .call_value(
            "assets.update_metadata",
            json!({
                "items": [{
                    "asset_id": assets[0].0,
                    "expected_metadata_revision": 1,
                    "patch": {"notes": "x"}
                }]
            }),
            None,
        )
        .expect("disabled approval update");
    let disabled_details = &disabled["items"][0]["error"]["details"];
    assert_eq!(disabled_details["reason"], json!("field_restricted"));
    assert!(
        !disabled_details
            .as_object()
            .unwrap()
            .contains_key("approval_required")
    );
    ws.admin
        .admin_approval_policy_set(
            &ApprovalPolicySetParams {
                bulk_delete_threshold: None,
                approval_ttl_seconds: None,
                restricted_field_approval: Some(true),
                max_pending_per_session: None,
            },
            None,
        )
        .expect("enable field approval");

    // Atomic batch abort still creates the restricted-field approval and
    // reports it on the failed entry while rolling back the other item.
    let atomic = expect_api_error(data.call_value(
        "assets.update_metadata",
        json!({
            "atomic": true,
            "items": [
                {
                    "asset_id": assets[0].0,
                    "expected_metadata_revision": 1,
                    "patch": {"title": "不应提交"}
                },
                {
                    "asset_id": assets[1].0,
                    "expected_metadata_revision": 1,
                    "patch": {"notes": "需要审批"}
                }
            ]
        }),
        None,
    ));
    assert_eq!(atomic.code, ErrorCode::Conflict);
    assert_eq!(atomic.details["reason"], json!("atomic_batch_aborted"));
    let failure = &atomic.details["failures"][0];
    assert_eq!(failure["item_index"], json!(1));
    assert_eq!(
        failure["error"]["details"]["approval_required"],
        json!(true)
    );
    let atomic_approval = failure["error"]["details"]["approval_id"]
        .as_str()
        .expect("atomic approval id")
        .to_string();
    let approval_view = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: atomic_approval.clone(),
        })
        .expect("atomic approval persisted");
    assert_eq!(approval_view.status, ApprovalStatus::Pending);
    assert_eq!(
        ws.get_asset(&assets[0].0).metadata.fields.title.as_deref(),
        Some("测试图0")
    );

    // Execute on a bound-retry action is not executable.
    let bound = data
        .call_value(
            "assets.update_metadata",
            json!({
                "items": [{
                    "asset_id": assets[1].0,
                    "expected_metadata_revision": 1,
                    "patch": {"notes": "需要审批"}
                }]
            }),
            None,
        )
        .expect("bound restricted update");
    let bound_id = bound["items"][0]["error"]["details"]["approval_id"]
        .as_str()
        .expect("bound approval id")
        .to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: bound_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve bound");
    let not_executable = expect_api_error(ws.admin.admin_approval_execute(
        &ApprovalExecuteParams {
            approval_id: bound_id,
        },
        None,
    ));
    assert_eq!(not_executable.code, ErrorCode::InvalidRequest);
    assert_eq!(
        not_executable.details["reason"],
        json!("action_not_executable")
    );
}

#[test]
fn approval_request_target_session_id_rules() {
    let mut ws = Workspace::start();
    let assets = ws.import_static_assets(1);
    let asset_id = assets[0].0.clone();
    let session = ws.issue("identity-full", CapabilityTier::FullContentWrite);
    let session_id = session.session.session_id.clone();
    let mut data = ws.data_client(&session.token);
    let root_path = ws.temp_path("identity-root");
    fs::create_dir_all(&root_path).unwrap();
    let root_text = root_path.to_string_lossy().into_owned();

    // Admin-only actions reject any target_session_id (on the admin channel).
    for (action, params) in [
        ("output_root.add", json!({"path": root_text})),
        (
            "output_root.remove",
            json!({"root_id": uuid::Uuid::new_v4().to_string()}),
        ),
        (
            "admin.retention.purge",
            json!({"items": [{"asset_id": asset_id}]}),
        ),
    ] {
        let error = expect_api_error(ws.admin.approval_request(
            &ApprovalRequestParams {
                action: action.to_string(),
                params,
                target_session_id: Some(session_id.clone()),
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{action}");
        assert_eq!(
            error.details["field"],
            json!("target_session_id"),
            "{action}"
        );
        assert_eq!(
            error.details["reason"],
            json!("field_not_allowed"),
            "{action}"
        );
    }
    // Admin-only action from data still reports capability_required first.
    let denied_channel = expect_api_error(data.approval_request(
        &ApprovalRequestParams {
            action: "output_root.add".to_string(),
            params: json!({"path": root_text}),
            target_session_id: Some(session_id.clone()),
        },
        None,
    ));
    assert_eq!(denied_channel.code, ErrorCode::CapabilityRequired);
    assert_eq!(denied_channel.details["required_channel"], json!("admin"));

    // Non-session data actions reject target_session_id too.
    for (action, params) in [
        ("assets.trash", json!({"items": [{"asset_id": asset_id}]})),
        (
            "assets.update_metadata",
            json!({"items": [{
                "asset_id": asset_id,
                "expected_metadata_revision": 1,
                "patch": {"title": "不应写入"}
            }]}),
        ),
        (
            "assets.revert_metadata",
            json!({"items": [{
                "asset_id": asset_id,
                "expected_metadata_revision": 1,
                "to_revision": 1
            }]}),
        ),
    ] {
        let error = expect_api_error(data.approval_request(
            &ApprovalRequestParams {
                action: action.to_string(),
                params,
                target_session_id: Some(session_id.clone()),
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{action}");
        assert_eq!(
            error.details["field"],
            json!("target_session_id"),
            "{action}"
        );
        assert_eq!(
            error.details["reason"],
            json!("field_not_allowed"),
            "{action}"
        );
    }

    // Session actions require target_session_id == params.session_id.
    let read_session = ws.issue("identity-read", CapabilityTier::ReadOnly);
    let read_session_id = read_session.session.session_id.clone();
    let mut read_data = ws.data_client(&read_session.token);
    let set_tier = json!({"session_id": read_session_id, "tier": "metadata_write"});
    let mismatch = expect_api_error(read_data.approval_request(
        &ApprovalRequestParams {
            action: "session.set_tier".to_string(),
            params: set_tier.clone(),
            target_session_id: Some(session_id.clone()),
        },
        None,
    ));
    assert_eq!(mismatch.code, ErrorCode::InvalidRequest);
    assert_eq!(mismatch.details["field"], json!("target_session_id"));
    assert_eq!(mismatch.details["reason"], json!("invalid_value"));

    let matching = read_data
        .approval_request(
            &ApprovalRequestParams {
                action: "session.set_tier".to_string(),
                params: set_tier.clone(),
                target_session_id: Some(read_session_id.clone()),
            },
            None,
        )
        .expect("matching target session action");
    assert_eq!(
        matching.target_session_id.as_deref(),
        Some(read_session_id.as_str())
    );
    let admin_matching = ws
        .admin
        .approval_request(
            &ApprovalRequestParams {
                action: "session.set_tier".to_string(),
                params: set_tier,
                target_session_id: Some(read_session_id.clone()),
            },
            None,
        )
        .expect("admin matching target session action");
    assert_eq!(
        admin_matching.target_session_id.as_deref(),
        Some(read_session_id.as_str())
    );
    assert_ne!(matching.approval_id, admin_matching.approval_id);
    let _ = session_id;
}

#[test]
fn approval_id_metadata_requests_reject_multiple_items() {
    let mut ws = Workspace::start();
    let assets = ws.import_static_assets(2);
    let first = assets[0].0.clone();
    let second = assets[1].0.clone();
    ws.admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "notes".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![FieldSourceKind::Human]),
            },
            None,
        )
        .expect("restrict notes");
    let session = ws.issue("multi-item-approval", CapabilityTier::MetadataWrite);
    let mut data = ws.data_client(&session.token);
    let denied = data
        .call_value(
            "assets.update_metadata",
            json!({
                "items": [{
                    "asset_id": first,
                    "expected_metadata_revision": 1,
                    "patch": {"notes": "AI 备注"}
                }]
            }),
            None,
        )
        .expect("restricted single item");
    let approval_id = denied["items"][0]["error"]["details"]["approval_id"]
        .as_str()
        .expect("approval id")
        .to_string();
    ws.admin
        .admin_approval_decide(
            &ApprovalDecideParams {
                approval_id: approval_id.clone(),
                decision: ApprovalDecision::Approve,
                reason: None,
            },
            None,
        )
        .expect("approve single-item approval");

    let revision_first = ws.get_asset(&first).metadata_revision;
    let revision_second = ws.get_asset(&second).metadata_revision;
    let multi_update = json!({
        "approval_id": approval_id,
        "items": [
            {
                "asset_id": first,
                "expected_metadata_revision": 1,
                "patch": {"notes": "AI 备注"}
            },
            {
                "asset_id": second,
                "expected_metadata_revision": 1,
                "patch": {"title": "第二项"}
            }
        ]
    });
    for atomic in [false, true] {
        let params = if atomic {
            let mut value = multi_update.clone();
            value["atomic"] = json!(true);
            value
        } else {
            multi_update.clone()
        };
        let error = expect_api_error(data.call_value("assets.update_metadata", params, None));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.details["field"], json!("items"));
        assert_eq!(error.details["reason"], json!("single_item_required"));
    }
    assert_eq!(ws.get_asset(&first).metadata_revision, revision_first);
    assert_eq!(ws.get_asset(&second).metadata_revision, revision_second);
    let still_approved = ws
        .admin
        .admin_approval_get(&ApprovalGetParams {
            approval_id: approval_id.clone(),
        })
        .expect("approval after rejected multi-item update");
    assert_eq!(still_approved.status, ApprovalStatus::Approved);

    let multi_revert = json!({
        "approval_id": approval_id,
        "items": [
            {
                "asset_id": first,
                "expected_metadata_revision": 1,
                "to_revision": 1
            },
            {
                "asset_id": second,
                "expected_metadata_revision": 1,
                "to_revision": 1
            }
        ]
    });
    let revert_error =
        expect_api_error(data.call_value("assets.revert_metadata", multi_revert, None));
    assert_eq!(revert_error.code, ErrorCode::InvalidRequest);
    assert_eq!(revert_error.details["field"], json!("items"));
    assert_eq!(
        revert_error.details["reason"],
        json!("single_item_required")
    );
    assert_eq!(
        ws.admin
            .admin_approval_get(&ApprovalGetParams {
                approval_id: approval_id.clone(),
            })
            .expect("approval after rejected multi-item revert")
            .status,
        ApprovalStatus::Approved
    );

    // The same approval still works for its bound single item.
    let single = data
        .call_value(
            "assets.update_metadata",
            json!({
                "approval_id": approval_id,
                "items": [{
                    "asset_id": first,
                    "expected_metadata_revision": 1,
                    "patch": {"notes": "AI 备注"}
                }]
            }),
            None,
        )
        .expect("bound single item retry");
    assert_eq!(single["items"][0]["status"], json!("updated"));
    assert_eq!(
        ws.admin
            .admin_approval_get(&ApprovalGetParams {
                approval_id: approval_id.clone(),
            })
            .expect("consumed approval")
            .status,
        ApprovalStatus::Consumed
    );
}
