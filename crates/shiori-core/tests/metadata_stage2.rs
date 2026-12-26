use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::samples::{self, SampleCode};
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
    fn start(library: &Path, runtime: &Path, log: &Path) -> (Self, ApiClient) {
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
        let mut proc = Self {
            child: command.spawn().expect("spawn shiori-core"),
            runtime: runtime.to_path_buf(),
            log: log.to_path_buf(),
            finished: false,
        };
        let client = proc.wait_ready();
        (proc, client)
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
                    "core did not become ready in time; log: {}",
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

struct Workspace {
    _tmp: TempDir,
    library: PathBuf,
    runtime: PathBuf,
    log: PathBuf,
    samples_root: PathBuf,
}

fn make_workspace() -> Workspace {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let samples_root = tmp.path().join("samples");
    samples::write_sample_tree(&samples_root).expect("write samples");
    Workspace {
        _tmp: tmp,
        library,
        runtime,
        log,
        samples_root,
    }
}

fn open_db(library: &Path) -> Connection {
    Connection::open(library.join("catalog.db")).expect("open catalog")
}

fn wait_job(admin: &mut ApiClient, job_id: &str) -> JobView {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let job = admin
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

fn add_root(admin: &mut ApiClient, root: &Path) -> String {
    admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: root.to_string_lossy().into_owned(),
                label: Some("samples".to_string()),
            },
            None,
        )
        .expect("add import root")
        .root
        .root_id
}

struct TestSession {
    client: ApiClient,
    session_id: String,
}

fn issue_session(
    admin: &mut ApiClient,
    runtime: &Path,
    kind: PrincipalKind,
    subject: &str,
    tier: CapabilityTier,
) -> TestSession {
    let issued = admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind,
                id: subject.to_string(),
                display_name: Some(format!("{subject}-display")),
            },
            adapter: "mcp".to_string(),
            client_name: Some(format!("{subject}-client")),
            tier: Some(tier),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue session");
    let session_id = issued.session.session_id.clone();
    let client = ApiClient::connect_data(runtime, &issued.token).expect("data client");
    TestSession { client, session_id }
}

#[derive(Clone, Debug)]
struct ImportedAsset {
    asset_id: String,
    version_id: String,
}

fn single_structure() -> FrameStructureSpec {
    FrameStructureSpec {
        mode: FrameStructureMode::Single,
        grid: None,
        empty_keys: None,
        frames: None,
        sequences: None,
    }
}

fn import_items(
    admin: &mut ApiClient,
    root_id: &str,
    items: Vec<ImportManifestItem>,
) -> Vec<ImportedAsset> {
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.to_string()),
                manifest: ImportManifest { items },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan");
    assert_eq!(
        plan.failure_count, 0,
        "import plan failures: {:?}",
        plan.items
    );
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit");
    let job = wait_job(admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "import job: {job:?}");
    let JobResult::ImportCommit(result) = job.result.expect("job result") else {
        panic!("expected import_commit result");
    };
    result
        .items
        .iter()
        .map(|item| ImportedAsset {
            asset_id: item.asset_id.clone().expect("asset_id"),
            version_id: item.version_id.clone().expect("version_id"),
        })
        .collect()
}

fn import_static(
    admin: &mut ApiClient,
    root_id: &str,
    source: &str,
    metadata: MetadataFields,
) -> ImportedAsset {
    let mut items = import_items(
        admin,
        root_id,
        vec![ImportManifestItem {
            source: source.to_string(),
            files: None,
            metadata: Some(metadata),
            frame_structure: Some(single_structure()),
            placement: None,
        }],
    );
    items.remove(0)
}

fn get_asset(admin: &mut ApiClient, asset_id: &str) -> AssetView {
    admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_id.to_string(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets.get")
        .items
        .remove(0)
        .asset
        .expect("asset")
}

fn update_item(asset_id: &str, revision: u64, patch: MetadataPatch) -> UpdateMetadataItem {
    UpdateMetadataItem {
        asset_id: asset_id.to_string(),
        expected_metadata_revision: revision,
        expected_version: None,
        mode: None,
        patch,
    }
}

fn update_patch(
    client: &mut ApiClient,
    asset_id: &str,
    revision: u64,
    patch: MetadataPatch,
) -> UpdateMetadataResult {
    client
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![update_item(asset_id, revision, patch)],
            },
            None,
        )
        .expect("update_metadata")
}

// ---------------------------------------------------------------------------
// Minimal semantic provider stub
// ---------------------------------------------------------------------------

struct StubServer {
    endpoint: String,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl StubServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("stub addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !server_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        std::thread::spawn(move || handle_stub(stream));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            endpoint: format!("http://{}", addr),
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for StubServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_stub(mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut header_end = None;
    let mut content_length = 0usize;
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                raw.extend_from_slice(&chunk[..read]);
                if header_end.is_none()
                    && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    let end = pos + 4;
                    header_end = Some(end);
                    let text = String::from_utf8_lossy(&raw[..pos]);
                    for line in text.lines().skip(1) {
                        if let Some((name, value)) = line.split_once(':')
                            && name.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_length = value.trim().parse().unwrap_or(0);
                        }
                    }
                }
                if let Some(end) = header_end
                    && raw.len() >= end + content_length
                {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let Some(end) = header_end else {
        return;
    };
    let body = &raw[end..end + content_length.min(raw.len().saturating_sub(end))];
    let Ok(request) = serde_json::from_slice::<Value>(body) else {
        return;
    };
    let task = request
        .get("task_kind")
        .and_then(Value::as_str)
        .unwrap_or("");
    let frames_seen: Vec<String> = request["input"]["frame_manifest"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item["frame_key"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let tags: Vec<&str> = match request.get("version").and_then(Value::as_str) {
        Some("tag-batch-1") => vec!["灰白"],
        Some("tag-batch-2") => vec!["向上爆发"],
        _ => vec!["向上爆发", "灰白", "未受控标签"],
    };
    let response = match task {
        "semantic_analysis" => json!({
            "summary": "stub semantic summary",
            "description": "stub semantic description",
            "tags": tags,
            "applicable_scenes": ["角色脚下"],
            "confidence": 0.95,
            "frames_seen": frames_seen,
        }),
        "text_embedding" => json!({ "embedding": [0.1, 0.2, 0.3, 0.4] }),
        "visual_embedding" => json!({ "embedding": [0.5, 0.6, 0.7] }),
        _ => json!({ "error": "unexpected task" }),
    };
    let status = if task == "semantic_analysis"
        || task.starts_with("text_")
        || task.starts_with("visual_")
    {
        "200 OK"
    } else {
        "400 Bad Request"
    };
    let body_bytes = serde_json::to_vec(&response).unwrap_or_default();
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body_bytes.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body_bytes);
    let _ = stream.flush();
}

fn configure_semantic_provider(admin: &mut ApiClient, server: &StubServer) {
    configure_semantic_provider_version(admin, server, "1");
}

fn configure_semantic_provider_version(admin: &mut ApiClient, server: &StubServer, version: &str) {
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "stub-model".to_string(),
                version: version.to_string(),
                capabilities: vec![TaskKind::SemanticAnalysis],
                cost_cents_per_call: 1,
                api_key_env: None,
                enabled: Some(true),

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("set provider");
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(100),
                max_concurrency: Some(2),
            },
            None,
        )
        .expect("settings");
    admin
        .analysis_policy_set(
            &AnalysisPolicy {
                task_kind: TaskKind::SemanticAnalysis,
                enabled: true,
                trigger: AnalysisTrigger::Manual,
                windows: None,
                provider_id: Some("stub".to_string()),
                outbound_authorized: true,
            },
            None,
        )
        .expect("policy");
}

// ---------------------------------------------------------------------------
// update_metadata modes, protection, normalization, relations and atomic
// ---------------------------------------------------------------------------

#[test]
fn metadata_update_fill_missing_protection_tags_relations_and_atomic() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let mut human = issue_session(
        &mut admin,
        &workspace.runtime,
        PrincipalKind::Human,
        "human-editor",
        CapabilityTier::MetadataWrite,
    )
    .client;
    let mut ai = issue_session(
        &mut admin,
        &workspace.runtime,
        PrincipalKind::Ai,
        "ai-editor",
        CapabilityTier::MetadataWrite,
    )
    .client;

    let asset1 = import_static(
        &mut admin,
        &root_id,
        SampleCode::D.relative_path(),
        MetadataFields {
            title: Some("人工标题".to_string()),
            description: Some("人工描述".to_string()),
            series: Some(" 系列甲 ".to_string()),
            tags: vec!["grey".to_string()],
            ..MetadataFields::default()
        },
    );
    let asset2 = import_static(
        &mut admin,
        &root_id,
        SampleCode::A.relative_path(),
        MetadataFields::default(),
    );

    // Imported tags normalize to their controlled canonical names.
    let imported = get_asset(&mut admin, &asset1.asset_id);
    assert_eq!(imported.metadata.fields.tags, vec!["灰白".to_string()]);
    assert_eq!(
        imported
            .metadata
            .field_sources
            .get("tags")
            .and_then(|source| source.review_status),
        Some(ReviewStatus::Accepted)
    );

    // A human writes the description; revision advances and source is accepted.
    let result = update_patch(
        &mut human,
        &asset1.asset_id,
        1,
        MetadataPatch {
            description: Some("人工描述（改）".to_string()),
            ..MetadataPatch::default()
        },
    );
    assert_eq!(result.items[0].status, UpdateMetadataItemStatus::Updated);
    assert_eq!(result.items[0].metadata_revision, Some(2));
    assert_eq!(
        result.items[0].changed_fields,
        vec!["description".to_string()]
    );

    // AI cannot overwrite the human value; the whole item fails.
    let error = update_patch(
        &mut ai,
        &asset1.asset_id,
        2,
        MetadataPatch {
            summary: Some("AI 摘要".to_string()),
            description: Some("AI 覆盖".to_string()),
            ..MetadataPatch::default()
        },
    );
    assert!(!error.items[0].ok);
    let api_error = error.items[0].error.as_ref().expect("error");
    assert_eq!(api_error.code, ErrorCode::Conflict);
    assert_eq!(api_error.details["reason"], "human_value_protected");
    assert_eq!(api_error.details["fields"], json!(["description"]));
    let unchanged = get_asset(&mut admin, &asset1.asset_id);
    assert_eq!(unchanged.metadata.revision, 2);
    assert_eq!(unchanged.metadata.fields.summary, None);

    // fill_missing skips the human value and fills only the missing summary.
    let fill = ai
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![UpdateMetadataItem {
                    asset_id: asset1.asset_id.clone(),
                    expected_metadata_revision: 2,
                    expected_version: None,
                    mode: Some(MetadataUpdateMode::FillMissing),
                    patch: MetadataPatch {
                        summary: Some("AI 摘要".to_string()),
                        description: Some("AI 覆盖".to_string()),
                        tags_add: Some(vec!["gray".to_string()]),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("fill_missing");
    assert_eq!(fill.items[0].status, UpdateMetadataItemStatus::Updated);
    assert_eq!(fill.items[0].changed_fields, vec!["summary".to_string()]);
    assert_eq!(
        fill.items[0].skipped_fields,
        vec!["description".to_string(), "tags".to_string()]
    );
    let after_fill = get_asset(&mut admin, &asset1.asset_id);
    assert_eq!(
        after_fill.metadata.fields.summary.as_deref(),
        Some("AI 摘要")
    );
    assert_eq!(
        after_fill.metadata.fields.description.as_deref(),
        Some("人工描述（改）")
    );
    let summary_source = after_fill
        .metadata
        .field_sources
        .get("summary")
        .expect("summary source");
    assert_eq!(summary_source.kind, FieldSourceKind::Ai);
    assert_eq!(summary_source.review_status, Some(ReviewStatus::Unreviewed));

    // Tag normalization, removal and conflicts.
    let tags = update_patch(
        &mut admin,
        &asset2.asset_id,
        1,
        MetadataPatch {
            tags_add: Some(vec![" gray ".to_string(), " 新标签 ".to_string()]),
            ..MetadataPatch::default()
        },
    );
    assert_eq!(tags.items[0].status, UpdateMetadataItemStatus::Updated);
    let fields = &get_asset(&mut admin, &asset2.asset_id).metadata.fields;
    assert_eq!(fields.tags, vec!["灰白".to_string(), "新标签".to_string()]);
    let conflict = update_patch(
        &mut admin,
        &asset2.asset_id,
        2,
        MetadataPatch {
            tags_add: Some(vec!["gray".to_string()]),
            tags_remove: Some(vec!["grey".to_string()]),
            ..MetadataPatch::default()
        },
    );
    assert!(!conflict.items[0].ok);
    let tag_error = conflict.items[0].error.as_ref().expect("tag conflict");
    assert_eq!(tag_error.code, ErrorCode::InvalidRequest);
    assert_eq!(tag_error.details["reason"], "tag_conflict");

    // Relations: add, ordering, self/kind/target errors and remove.
    let relations = update_patch(
        &mut admin,
        &asset2.asset_id,
        2,
        MetadataPatch {
            relations_add: Some(vec![
                RelationRef {
                    kind: RelationKind::VariantOf,
                    asset_id: asset1.asset_id.clone(),
                },
                RelationRef {
                    kind: RelationKind::References,
                    asset_id: asset1.asset_id.clone(),
                },
            ]),
            ..MetadataPatch::default()
        },
    );
    assert_eq!(relations.items[0].status, UpdateMetadataItemStatus::Updated);
    let with_relations = get_asset(&mut admin, &asset2.asset_id);
    assert_eq!(
        with_relations.metadata.fields.relations,
        vec![
            RelationRef {
                kind: RelationKind::References,
                asset_id: asset1.asset_id.clone()
            },
            RelationRef {
                kind: RelationKind::VariantOf,
                asset_id: asset1.asset_id.clone()
            }
        ]
    );
    let removed = update_patch(
        &mut admin,
        &asset2.asset_id,
        3,
        MetadataPatch {
            relations_remove: Some(vec![RelationRef {
                kind: RelationKind::References,
                asset_id: asset1.asset_id.clone(),
            }]),
            ..MetadataPatch::default()
        },
    );
    assert_eq!(removed.items[0].status, UpdateMetadataItemStatus::Updated);
    assert_eq!(
        get_asset(&mut admin, &asset2.asset_id)
            .metadata
            .fields
            .relations,
        vec![RelationRef {
            kind: RelationKind::VariantOf,
            asset_id: asset1.asset_id.clone()
        }]
    );

    let errors = admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![
                    update_item(
                        &asset2.asset_id,
                        4,
                        MetadataPatch {
                            relations_add: Some(vec![RelationRef {
                                kind: RelationKind::DerivedFrom,
                                asset_id: asset1.asset_id.clone(),
                            }]),
                            ..MetadataPatch::default()
                        },
                    ),
                    update_item(
                        &asset2.asset_id,
                        4,
                        MetadataPatch {
                            relations_add: Some(vec![RelationRef {
                                kind: RelationKind::VariantOf,
                                asset_id: asset2.asset_id.clone(),
                            }]),
                            ..MetadataPatch::default()
                        },
                    ),
                    update_item(
                        &asset2.asset_id,
                        4,
                        MetadataPatch {
                            relations_add: Some(vec![RelationRef {
                                kind: RelationKind::References,
                                asset_id: "018f4c2a-0000-7000-8000-000000000099".to_string(),
                            }]),
                            ..MetadataPatch::default()
                        },
                    ),
                ],
            },
            None,
        )
        .expect("relation errors");
    assert_eq!(
        errors.items[0].error.as_ref().unwrap().details["reason"],
        "invalid_relation_kind"
    );
    assert_eq!(
        errors.items[1].error.as_ref().unwrap().details["reason"],
        "self_relation"
    );
    assert_eq!(
        errors.items[2].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    assert_eq!(
        errors.items[2].error.as_ref().unwrap().details["target_asset_id"],
        "018f4c2a-0000-7000-8000-000000000099"
    );

    // Unknown and read-only patch fields are per-item errors; common misuse
    // points at the supported delta keys or commands.
    for (patch, expected_field, hint) in [
        (
            json!({ "collections": [] }),
            "collections",
            "collections.update",
        ),
        (json!({ "tags": ["甲"] }), "tags", "tags_add"),
        (json!({ "relations": [] }), "relations", "relations_add"),
    ] {
        let raw = admin
            .call_value(
                "assets.update_metadata",
                json!({
                    "items": [{
                        "asset_id": asset2.asset_id,
                        "expected_metadata_revision": 4,
                        "patch": patch
                    }]
                }),
                None,
            )
            .expect("invalid patch field");
        assert_eq!(raw["items"][0]["ok"], false);
        assert_eq!(raw["items"][0]["error"]["details"]["field"], expected_field);
        assert_eq!(
            raw["items"][0]["error"]["details"]["reason"],
            "field_not_writable"
        );
        let message = raw["items"][0]["error"]["message"].as_str().unwrap();
        assert!(
            message.contains(hint),
            "message for {expected_field} should mention {hint}: {message}"
        );
    }

    // Field policy: restrict notes to human sessions and enforce it.
    let policy = admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "notes".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![FieldSourceKind::Human]),
            },
            None,
        )
        .expect("field policy set");
    assert_eq!(policy.mode, FieldPolicyMode::Restricted);
    let denied = update_patch(
        &mut ai,
        &asset2.asset_id,
        4,
        MetadataPatch {
            notes: Some("AI 备注".to_string()),
            ..MetadataPatch::default()
        },
    );
    assert!(!denied.items[0].ok);
    let denied_error = denied.items[0].error.as_ref().unwrap();
    assert_eq!(denied_error.code, ErrorCode::OutOfScope);
    assert_eq!(denied_error.details["reason"], "field_restricted");
    assert_eq!(denied_error.details["allowed_kinds"], json!(["human"]));
    let allowed = update_patch(
        &mut human,
        &asset2.asset_id,
        4,
        MetadataPatch {
            notes: Some("人工备注".to_string()),
            ..MetadataPatch::default()
        },
    );
    assert_eq!(allowed.items[0].status, UpdateMetadataItemStatus::Updated);

    // Atomic batch: one stale item aborts the whole batch.
    let before = get_asset(&mut admin, &asset2.asset_id).metadata.revision;
    let abort = expect_api_error(admin.assets_update_metadata(
        &UpdateMetadataParams {
            approval_id: None,
            dry_run: None,
            atomic: Some(true),
            items: vec![
                update_item(
                    &asset1.asset_id,
                    3,
                    MetadataPatch {
                        title: Some("不应写入".to_string()),
                        ..MetadataPatch::default()
                    },
                ),
                update_item(
                    &asset2.asset_id,
                    1,
                    MetadataPatch {
                        title: Some("版本过期".to_string()),
                        ..MetadataPatch::default()
                    },
                ),
            ],
        },
        Some("atomic-fail"),
    ));
    assert_eq!(abort.code, ErrorCode::Conflict);
    assert_eq!(abort.details["reason"], "atomic_batch_aborted");
    assert_eq!(abort.details["failures"][0]["item_index"], 1);
    assert_eq!(get_asset(&mut admin, &asset1.asset_id).metadata.revision, 3);
    assert_eq!(
        get_asset(&mut admin, &asset2.asset_id).metadata.revision,
        before
    );

    proc.stop();
}

// ---------------------------------------------------------------------------
// revert and review metadata
// ---------------------------------------------------------------------------

#[test]
fn metadata_revert_and_review_lifecycle() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let mut ai = issue_session(
        &mut admin,
        &workspace.runtime,
        PrincipalKind::Ai,
        "ai-review",
        CapabilityTier::MetadataWrite,
    )
    .client;
    let mut human = issue_session(
        &mut admin,
        &workspace.runtime,
        PrincipalKind::Human,
        "human-review",
        CapabilityTier::MetadataWrite,
    )
    .client;
    let asset = import_static(
        &mut admin,
        &root_id,
        SampleCode::D.relative_path(),
        MetadataFields {
            title: Some("原题".to_string()),
            summary: Some("原摘要".to_string()),
            tags: vec!["初始".to_string()],
            ..MetadataFields::default()
        },
    );

    admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![update_item(
                    &asset.asset_id,
                    1,
                    MetadataPatch {
                        title: Some("第二版".to_string()),
                        ..MetadataPatch::default()
                    },
                )],
            },
            None,
        )
        .expect("rev2");
    admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![update_item(
                    &asset.asset_id,
                    2,
                    MetadataPatch {
                        title: Some("第三版".to_string()),
                        tags_add: Some(vec!["第二标签".to_string()]),
                        ..MetadataPatch::default()
                    },
                )],
            },
            None,
        )
        .expect("rev3");

    let dry = admin
        .assets_revert_metadata(
            &RevertMetadataParams {
                approval_id: None,
                dry_run: Some(true),
                atomic: None,
                items: vec![RevertMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 3,
                    to_revision: 1,
                    fields: Some(vec!["title".to_string()]),
                }],
            },
            None,
        )
        .expect("revert dry run");
    assert_eq!(dry.items[0].status, UpdateMetadataItemStatus::WouldUpdate);
    assert!(!dry.items[0].applied);
    assert_eq!(dry.items[0].changed_fields, vec!["title".to_string()]);
    assert_eq!(get_asset(&mut admin, &asset.asset_id).metadata.revision, 3);

    let reverted = admin
        .assets_revert_metadata(
            &RevertMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![RevertMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 3,
                    to_revision: 1,
                    fields: Some(vec!["title".to_string()]),
                }],
            },
            Some("revert-key"),
        )
        .expect("revert");
    assert_eq!(reverted.items[0].status, UpdateMetadataItemStatus::Updated);
    assert_eq!(reverted.items[0].metadata_revision, Some(4));
    assert_eq!(reverted.items[0].changed_fields, vec!["title".to_string()]);
    let view = get_asset(&mut admin, &asset.asset_id);
    assert_eq!(view.metadata.fields.title.as_deref(), Some("原题"));
    assert_eq!(view.metadata.fields.summary.as_deref(), Some("原摘要"));
    assert_eq!(
        view.metadata.fields.tags,
        vec!["初始".to_string(), "第二标签".to_string()]
    );
    assert_eq!(
        view.metadata.history.last().unwrap().changes[0].after,
        json!("原题")
    );
    let replay = admin
        .assets_revert_metadata(
            &RevertMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![RevertMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 3,
                    to_revision: 1,
                    fields: Some(vec!["title".to_string()]),
                }],
            },
            Some("revert-key"),
        )
        .expect("revert replay");
    assert_eq!(replay.items[0].metadata_revision, Some(4));
    assert_eq!(get_asset(&mut admin, &asset.asset_id).metadata.revision, 4);

    let invalid_to = admin
        .assets_revert_metadata(
            &RevertMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![RevertMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 4,
                    to_revision: 4,
                    fields: None,
                }],
            },
            None,
        )
        .expect("invalid to_revision");
    assert!(!invalid_to.items[0].ok);
    assert_eq!(
        invalid_to.items[0].error.as_ref().unwrap().details["reason"],
        "invalid_to_revision"
    );
    let invalid_field = admin
        .assets_revert_metadata(
            &RevertMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![RevertMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 4,
                    to_revision: 1,
                    fields: Some(vec!["collections".to_string()]),
                }],
            },
            None,
        )
        .expect("invalid field");
    assert_eq!(
        invalid_field.items[0].error.as_ref().unwrap().details["reason"],
        "unknown_field"
    );

    // AI-written fields start unreviewed; AI cannot review, a human can.
    let ai_write = ai
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![update_item(
                    &asset.asset_id,
                    4,
                    MetadataPatch {
                        description: Some("AI 描述".to_string()),
                        category: Some("AI 分类".to_string()),
                        ..MetadataPatch::default()
                    },
                )],
            },
            None,
        )
        .expect("ai write");
    assert_eq!(ai_write.items[0].status, UpdateMetadataItemStatus::Updated);
    assert_eq!(ai_write.items[0].metadata_revision, Some(5));
    let ai_review = ai
        .assets_review_metadata(
            &ReviewMetadataParams {
                dry_run: None,
                atomic: None,
                items: vec![ReviewMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 5,
                    fields: vec!["description".to_string()],
                }],
            },
            None,
        )
        .expect("ai review");
    let ai_error = ai_review.items[0].error.as_ref().unwrap();
    assert_eq!(ai_error.code, ErrorCode::OutOfScope);
    assert_eq!(ai_error.details["reason"], "review_requires_human");

    let review_dry = human
        .assets_review_metadata(
            &ReviewMetadataParams {
                dry_run: Some(true),
                atomic: None,
                items: vec![ReviewMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 5,
                    fields: vec!["category".to_string(), "description".to_string()],
                }],
            },
            None,
        )
        .expect("review dry run");
    assert_eq!(review_dry.items[0].status, ReviewItemStatus::WouldReview);
    assert_eq!(
        review_dry.items[0].fields,
        vec!["description".to_string(), "category".to_string()]
    );
    assert_eq!(review_dry.items[0].metadata_revision, Some(5));

    let review = human
        .assets_review_metadata(
            &ReviewMetadataParams {
                dry_run: None,
                atomic: None,
                items: vec![ReviewMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 5,
                    fields: vec!["description".to_string(), "category".to_string()],
                }],
            },
            Some("review-key"),
        )
        .expect("review");
    assert_eq!(review.items[0].status, ReviewItemStatus::Reviewed);
    assert!(review.items[0].applied);
    assert_eq!(
        review.items[0].fields,
        vec!["description".to_string(), "category".to_string()]
    );
    assert_eq!(review.items[0].metadata_revision, Some(5));
    let view = get_asset(&mut admin, &asset.asset_id);
    assert_eq!(view.metadata.revision, 5);
    let source = view.metadata.field_sources.get("description").unwrap();
    assert_eq!(source.review_status, Some(ReviewStatus::Accepted));
    assert_eq!(source.reviewer_id.as_deref(), Some("human-review"));
    assert!(source.reviewed_at.is_some());
    assert_eq!(source.kind, FieldSourceKind::Ai);

    let again = human
        .assets_review_metadata(
            &ReviewMetadataParams {
                dry_run: None,
                atomic: None,
                items: vec![ReviewMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 5,
                    fields: vec!["description".to_string(), "category".to_string()],
                }],
            },
            Some("review-key"),
        )
        .expect("review replay");
    assert_eq!(again.items[0].status, ReviewItemStatus::Reviewed);
    assert_eq!(again.items[0].metadata_revision, Some(5));

    let again_new_key = human
        .assets_review_metadata(
            &ReviewMetadataParams {
                dry_run: None,
                atomic: None,
                items: vec![ReviewMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 5,
                    fields: vec!["description".to_string()],
                }],
            },
            None,
        )
        .expect("review unchanged");
    assert_eq!(again_new_key.items[0].status, ReviewItemStatus::Unchanged);
    assert!(again_new_key.items[0].fields.is_empty());

    let missing_field = human
        .assets_review_metadata(
            &ReviewMetadataParams {
                dry_run: None,
                atomic: None,
                items: vec![ReviewMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 5,
                    fields: vec!["notes".to_string()],
                }],
            },
            None,
        )
        .expect("review missing field");
    assert!(!missing_field.items[0].ok);
    assert_eq!(
        missing_field.items[0].error.as_ref().unwrap().details["reason"],
        "field_missing"
    );

    let request_error = expect_api_error(human.assets_review_metadata(
        &ReviewMetadataParams {
            dry_run: None,
            atomic: None,
            items: vec![ReviewMetadataItem {
                asset_id: asset.asset_id.clone(),
                expected_metadata_revision: 5,
                fields: vec!["tags_add".to_string()],
            }],
        },
        None,
    ));
    assert_eq!(request_error.code, ErrorCode::InvalidRequest);
    assert_eq!(request_error.details["field"], "fields");

    // Human value protection and field policy also guard reverts.
    let protected = admin
        .assets_revert_metadata(
            &RevertMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![RevertMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 5,
                    to_revision: 2,
                    fields: Some(vec!["title".to_string()]),
                }],
            },
            None,
        )
        .expect("revert title");
    assert_eq!(protected.items[0].status, UpdateMetadataItemStatus::Updated);
    // AI reverting a human/admin-written value is protected.
    let protected_ai = ai
        .assets_revert_metadata(
            &RevertMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![RevertMetadataItem {
                    asset_id: asset.asset_id.clone(),
                    expected_metadata_revision: 6,
                    to_revision: 3,
                    fields: Some(vec!["title".to_string()]),
                }],
            },
            None,
        )
        .expect("ai revert");
    assert!(!protected_ai.items[0].ok);
    assert_eq!(
        protected_ai.items[0].error.as_ref().unwrap().details["reason"],
        "human_value_protected"
    );

    proc.stop();
}

// ---------------------------------------------------------------------------
// collections, keyset pagination, facets and coverage scopes
// ---------------------------------------------------------------------------

#[test]
fn collections_membership_revisions_filters_and_keyset_paging() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let mut ai = issue_session(
        &mut admin,
        &workspace.runtime,
        PrincipalKind::Ai,
        "ai-collections",
        CapabilityTier::MetadataWrite,
    )
    .client;

    let mut assets = Vec::new();
    for index in 0..5 {
        let source = match index {
            0 => SampleCode::D.relative_path(),
            1 => SampleCode::A.relative_path(),
            2 => SampleCode::B.relative_path(),
            3 => SampleCode::C.relative_path(),
            _ => SampleCode::D.relative_path(),
        };
        let metadata = MetadataFields {
            title: Some(format!("资产 {index}")),
            description: (index == 0 || index == 4).then_some(format!("描述 {index}")),
            series: (index < 3).then_some("系列甲".to_string()),
            tags: if index == 4 {
                vec!["gray".to_string()]
            } else {
                vec![]
            },
            ..MetadataFields::default()
        };
        assets.push(import_static(&mut admin, &root_id, source, metadata));
    }
    let ids: Vec<String> = assets.iter().map(|asset| asset.asset_id.clone()).collect();

    // Dry-run create does not persist or return IDs.
    let dry_create = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: Some(true),
                atomic: None,
                operations: vec![CollectionOperation::Create {
                    name: " 特效 ".to_string(),
                    description: Some("测试集合".to_string()),
                }],
            },
            None,
        )
        .expect("dry create");
    assert_eq!(
        dry_create.operations[0].status,
        CollectionOperationStatus::WouldApply
    );
    assert!(dry_create.operations[0].collection_id.is_none());
    assert!(dry_create.operations[0].revision.is_none());
    assert!(
        admin
            .collections_list(&CollectionsListParams::default())
            .unwrap()
            .collections
            .is_empty()
    );

    let created = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![
                    CollectionOperation::Create {
                        name: " 特效 ".to_string(),
                        description: Some("测试集合".to_string()),
                    },
                    CollectionOperation::Create {
                        name: "特效".to_string(),
                        description: None,
                    },
                ],
            },
            Some("create-collection"),
        )
        .expect("create collection");
    assert_eq!(
        created.operations[0].status,
        CollectionOperationStatus::Applied
    );
    assert_eq!(created.operations[0].revision, Some(1));
    let collection_id = created.operations[0]
        .collection_id
        .clone()
        .expect("collection id");
    assert!(!created.operations[1].ok);
    assert_eq!(
        created.operations[1].error.as_ref().unwrap().details["reason"],
        "collection_name_exists"
    );

    let replay = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![
                    CollectionOperation::Create {
                        name: " 特效 ".to_string(),
                        description: Some("测试集合".to_string()),
                    },
                    CollectionOperation::Create {
                        name: "特效".to_string(),
                        description: None,
                    },
                ],
            },
            Some("create-collection"),
        )
        .expect("create replay");
    assert_eq!(
        replay.operations[0].collection_id,
        Some(collection_id.clone())
    );

    // Add members with dedupe: each changed asset gets a metadata revision.
    let added = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::AddMembers {
                    collection_id: collection_id.clone(),
                    asset_ids: vec![ids[0].clone(), ids[1].clone(), ids[0].clone()],
                }],
            },
            Some("add-members"),
        )
        .expect("add members");
    assert_eq!(
        added.operations[0].status,
        CollectionOperationStatus::Applied
    );
    assert_eq!(
        added.operations[0].added,
        vec![ids[0].clone(), ids[1].clone()]
    );
    assert_eq!(added.operations[0].revision, Some(2));
    let listed = admin
        .collections_list(&CollectionsListParams {
            collection_ids: Some(vec![collection_id.clone(), "unknown".to_string()]),
        })
        .expect("list")
        .collections;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].member_count, 2);
    assert_eq!(listed[0].revision, 2);
    let asset0 = get_asset(&mut admin, &ids[0]);
    assert_eq!(asset0.metadata.revision, 2);
    assert_eq!(
        asset0.metadata.fields.collections,
        vec![collection_id.clone()]
    );
    assert_eq!(
        asset0.metadata.history.last().unwrap().changes[0].field,
        "collections"
    );
    assert_eq!(
        asset0.metadata.field_sources["collections"].kind,
        FieldSourceKind::Ai
    );
    assert_eq!(
        asset0.metadata.field_sources["collections"].review_status,
        Some(ReviewStatus::Accepted)
    );

    // Adding existing members again is unchanged and does not bump revisions.
    let unchanged = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::AddMembers {
                    collection_id: collection_id.clone(),
                    asset_ids: vec![ids[0].clone()],
                }],
            },
            None,
        )
        .expect("unchanged add");
    assert_eq!(
        unchanged.operations[0].status,
        CollectionOperationStatus::Unchanged
    );
    assert_eq!(unchanged.operations[0].revision, Some(2));
    assert_eq!(get_asset(&mut admin, &ids[0]).metadata.revision, 2);

    // Dry-run remove reports would_apply without changing state.
    let dry_remove = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: Some(true),
                atomic: None,
                operations: vec![CollectionOperation::RemoveMembers {
                    collection_id: collection_id.clone(),
                    asset_ids: vec![ids[1].clone()],
                }],
            },
            None,
        )
        .expect("dry remove");
    assert_eq!(
        dry_remove.operations[0].status,
        CollectionOperationStatus::WouldApply
    );
    assert_eq!(dry_remove.operations[0].removed, vec![ids[1].clone()]);
    assert_eq!(get_asset(&mut admin, &ids[1]).metadata.revision, 2);

    // Trashed asset semantics: cannot be added, can be removed, not counted.
    admin
        .assets_trash(
            &TrashParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: ids[1].clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash");
    let add_trashed = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::AddMembers {
                    collection_id: collection_id.clone(),
                    asset_ids: vec![ids[1].clone()],
                }],
            },
            None,
        )
        .expect("add existing trashed member");
    assert!(!add_trashed.operations[0].ok);
    assert_eq!(
        add_trashed.operations[0].error.as_ref().unwrap().details["reason"],
        "asset_not_active"
    );
    let listed = admin
        .collections_list(&CollectionsListParams::default())
        .unwrap()
        .collections;
    assert_eq!(listed[0].member_count, 1);
    let removed = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::RemoveMembers {
                    collection_id: collection_id.clone(),
                    asset_ids: vec![ids[1].clone()],
                }],
            },
            None,
        )
        .expect("remove trashed");
    assert_eq!(
        removed.operations[0].status,
        CollectionOperationStatus::Applied
    );
    assert_eq!(removed.operations[0].removed, vec![ids[1].clone()]);
    let removed_asset = get_asset(&mut admin, &ids[1]);
    assert!(removed_asset.metadata.fields.collections.is_empty());
    let add_trashed_new = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::AddMembers {
                    collection_id: collection_id.clone(),
                    asset_ids: vec![ids[1].clone()],
                }],
            },
            None,
        )
        .expect("add trashed");
    assert!(!add_trashed_new.operations[0].ok);
    assert_eq!(
        add_trashed_new.operations[0]
            .error
            .as_ref()
            .unwrap()
            .details["reason"],
        "asset_not_active"
    );

    // Rename and stale revision checks.
    let stale = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Rename {
                    collection_id: collection_id.clone(),
                    expected_revision: Some(1),
                    name: Some("不应改名".to_string()),
                    description: None,
                }],
            },
            None,
        )
        .expect("stale rename");
    assert!(!stale.operations[0].ok);
    assert_eq!(
        stale.operations[0].error.as_ref().unwrap().code,
        ErrorCode::StaleRevision
    );
    let renamed = ai
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Rename {
                    collection_id: collection_id.clone(),
                    expected_revision: Some(3),
                    name: Some("爆发特效".to_string()),
                    description: Some("更新描述".to_string()),
                }],
            },
            None,
        )
        .expect("rename");
    assert_eq!(
        renamed.operations[0].status,
        CollectionOperationStatus::Applied
    );
    assert_eq!(renamed.operations[0].revision, Some(4));

    // Membership change events and audit.
    let db = open_db(&workspace.library);
    let mut statement = db
        .prepare(
            "SELECT detail_json FROM audit_events
             WHERE command = 'collections.update' AND resource = ?1
             ORDER BY seq ASC",
        )
        .expect("collection audit prepare");
    let audit_rows: Vec<String> = statement
        .query_map(
            rusqlite::params![format!("collection:{collection_id}")],
            |row| row.get(0),
        )
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    let add_audit = audit_rows
        .iter()
        .map(|row| serde_json::from_str::<Value>(row).unwrap())
        .find(|detail| detail["op"] == "add_members")
        .expect("add_members audit detail");
    assert_eq!(add_audit["added"], json!([ids[0], ids[1]]));
    let updated_events: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM events WHERE event_type = 'collection.updated'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(updated_events >= 1);
    let mut event_statement = db
        .prepare("SELECT data_json FROM events WHERE event_type = 'collection.updated'")
        .unwrap();
    let event_rows: Vec<String> = event_statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    for row in event_rows {
        let data: Value = serde_json::from_str(&row).unwrap();
        assert!(
            data["actor"]["principal_id"].is_string(),
            "collection.updated event missing actor: {data}"
        );
        assert!(
            data["actor"]["adapter"].is_string(),
            "collection.updated event missing adapter: {data}"
        );
        assert!(data.get("token").is_none());
    }

    // Filters, facets and keyset paging use the same normalized data.
    // Give asset 4 a collection too so collection filters have two members.
    ai.collections_update(
        &CollectionsUpdateParams {
            dry_run: None,
            atomic: None,
            operations: vec![CollectionOperation::AddMembers {
                collection_id: collection_id.clone(),
                asset_ids: vec![ids[4].clone()],
            }],
        },
        None,
    )
    .expect("add asset4");

    let search_res = admin
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters {
                collection_ids: Some(vec![collection_id.clone()]),
                series: Some("系列甲".to_string()),
                ..SearchFilters::default()
            },
            limit: Some(50),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("collection search");
    let mut found: Vec<String> = search_res
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    found.sort();
    assert_eq!(found, vec![ids[0].clone()]);
    assert_eq!(search_res.items[0].series.as_deref(), Some("系列甲"));

    let facets = admin
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec![
                "series".to_string(),
                "collection".to_string(),
                "completeness".to_string(),
                "tags".to_string(),
            ]),
        })
        .expect("facets");
    let by_name: HashMap<&str, &FacetField> = facets
        .fields
        .iter()
        .map(|field| (field.name.as_str(), field))
        .collect();
    let series_field = by_name["series"];
    assert!(
        series_field
            .values
            .iter()
            .any(|value| value.value == "系列甲" && value.count == 2)
    );
    assert_eq!(series_field.unknown_count, 2);
    let collection_field = by_name["collection"];
    let cv = collection_field
        .values
        .iter()
        .find(|value| value.value == collection_id)
        .expect("collection facet value");
    assert_eq!(cv.count, 2);
    assert_eq!(cv.aliases, vec!["爆发特效".to_string()]);
    assert_eq!(collection_field.unknown_count, 2);
    let completeness = by_name["completeness"];
    let missing_map: HashMap<&str, u64> = completeness
        .values
        .iter()
        .map(|value| (value.value.as_str(), value.count))
        .collect();
    assert_eq!(missing_map.get("description"), Some(&2));
    let tags_field = by_name["tags"];
    assert!(
        tags_field
            .values
            .iter()
            .any(|value| value.value == "灰白" && value.count == 1)
    );

    // Missing-field keyset paging: 5 assets, 3 missing description? assets 1 and 3.
    let page1 = admin
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters {
                missing_fields: Some(vec!["description".to_string()]),
                ..SearchFilters::default()
            },
            limit: Some(1),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("keyset page1");
    assert_eq!(page1.items.len(), 1);
    assert!(page1.has_more);
    let first_id = page1.items[0].asset_id.clone();
    let mut missing_ids = [ids[2].clone(), ids[3].clone()];
    missing_ids.sort();
    assert_eq!(first_id, missing_ids[0]);
    let cursor1 = page1.next_cursor.clone().expect("next cursor");
    // Fill the first page's asset; continuation must still return the rest.
    let first_revision = get_asset(&mut admin, &first_id).metadata.revision;
    admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![UpdateMetadataItem {
                    asset_id: first_id.clone(),
                    expected_metadata_revision: first_revision,
                    expected_version: None,
                    mode: Some(MetadataUpdateMode::FillMissing),
                    patch: MetadataPatch {
                        description: Some("补写".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("fill first page item");
    let page2 = admin
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters {
                missing_fields: Some(vec!["description".to_string()]),
                ..SearchFilters::default()
            },
            limit: Some(1),
            cursor: Some(cursor1.clone()),
            preview: None,
            result_level: None,
        })
        .expect("keyset page2");
    assert_eq!(page2.items.len(), 1);
    assert_eq!(page2.items[0].asset_id, missing_ids[1]);
    // Offset-type cursors and keyset cursors do not mix.
    let mismatch = expect_api_error(admin.assets_search(&SearchParams {
        query: None,
        filters: SearchFilters {
            missing_fields: Some(vec!["description".to_string()]),
            ..SearchFilters::default()
        },
        limit: Some(1),
        cursor: Some(cursor1.clone()),
        preview: None,
        result_level: Some(SearchResultLevel::Frame),
    }));
    assert_eq!(mismatch.code, ErrorCode::InvalidRequest);
    assert_eq!(mismatch.details["reason"], "invalid_cursor");
    let non_keyset = expect_api_error(admin.assets_search(&SearchParams {
        query: None,
        filters: SearchFilters::default(),
        limit: Some(10),
        cursor: Some(cursor1),
        preview: None,
        result_level: None,
    }));
    assert_eq!(non_keyset.details["reason"], "invalid_cursor");

    // Coverage scoped to the collection.
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams {
            asset_ids: None,
            collection_id: Some(collection_id.clone()),
        })
        .expect("collection coverage");
    assert_eq!(
        coverage.collection_id.as_deref(),
        Some(collection_id.as_str())
    );
    assert_eq!(coverage.total_active, 2);
    let preview = admin
        .analysis_batch_preview(&AnalysisBatchParams {
            task_kind: TaskKind::SemanticAnalysis,
            asset_ids: None,
            asset_class: None,
            collection_id: Some(collection_id.clone()),
            retry_failed: None,
        })
        .expect("collection batch preview");
    assert_eq!(preview.eligible_assets, 2);
    let conflict = expect_api_error(admin.analysis_batch_preview(&AnalysisBatchParams {
        task_kind: TaskKind::SemanticAnalysis,
        asset_ids: Some(vec![ids[0].clone()]),
        asset_class: None,
        collection_id: Some(collection_id.clone()),
        retry_failed: None,
    }));
    assert_eq!(conflict.code, ErrorCode::InvalidRequest);

    // Atomic collections batch aborts when one operation fails.
    let atomic = expect_api_error(ai.collections_update(
        &CollectionsUpdateParams {
            dry_run: None,
            atomic: Some(true),
            operations: vec![
                CollectionOperation::Create {
                    name: "原子集合".to_string(),
                    description: None,
                },
                CollectionOperation::Delete {
                    collection_id: "018f4c2a-0000-7000-8000-000000000099".to_string(),
                    expected_revision: None,
                },
            ],
        },
        Some("atomic-collections"),
    ));
    assert_eq!(atomic.code, ErrorCode::Conflict);
    assert_eq!(atomic.details["reason"], "atomic_batch_aborted");
    assert_eq!(atomic.details["failures"][0]["item_index"], 1);
    assert!(
        admin
            .collections_list(&CollectionsListParams::default())
            .unwrap()
            .collections
            .iter()
            .all(|collection| collection.name != "原子集合")
    );

    // Delete collection clears memberships and increments member revisions.
    let before_delete_rev = get_asset(&mut admin, &ids[0]).metadata.revision;
    let deleted = admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Delete {
                    collection_id: collection_id.clone(),
                    expected_revision: Some(5),
                }],
            },
            None,
        )
        .expect("delete collection");
    assert_eq!(
        deleted.operations[0].status,
        CollectionOperationStatus::Applied
    );
    assert!(
        get_asset(&mut admin, &ids[0])
            .metadata
            .fields
            .collections
            .is_empty()
    );
    assert_eq!(
        get_asset(&mut admin, &ids[0]).metadata.revision,
        before_delete_rev + 1
    );
    assert!(
        admin
            .collections_list(&CollectionsListParams::default())
            .unwrap()
            .collections
            .is_empty()
    );

    proc.stop();
}

// ---------------------------------------------------------------------------
// field policies, controlled terms, jobs.list and audit.read
// ---------------------------------------------------------------------------

#[test]
fn field_policies_controlled_terms_jobs_list_and_audit_read() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let mut session = issue_session(
        &mut admin,
        &workspace.runtime,
        PrincipalKind::Ai,
        "ai-audit",
        CapabilityTier::FullContentWrite,
    );

    let policies = admin.admin_field_policy_list().expect("field policy list");
    assert_eq!(policies.policies.len(), 10);
    assert_eq!(
        policies
            .policies
            .iter()
            .map(|policy| policy.field.as_str())
            .collect::<Vec<_>>(),
        vec![
            "title",
            "summary",
            "description",
            "category",
            "series",
            "applicable_scenes",
            "avoid_scenes",
            "notes",
            "tags",
            "relations"
        ]
    );
    assert!(
        policies
            .policies
            .iter()
            .all(|policy| policy.mode == FieldPolicyMode::Open)
    );
    let set = admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "series".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![]),
            },
            Some("policy-1"),
        )
        .expect("policy set");
    assert_eq!(set.mode, FieldPolicyMode::Restricted);
    assert!(set.allowed_kinds.is_empty());
    let replay = admin
        .admin_field_policy_set(
            &FieldPolicySetParams {
                field: "series".to_string(),
                mode: FieldPolicyMode::Restricted,
                allowed_kinds: Some(vec![]),
            },
            Some("policy-1"),
        )
        .expect("policy replay");
    assert_eq!(replay.updated_at, set.updated_at);
    let bad = expect_api_error(admin.admin_field_policy_set(
        &FieldPolicySetParams {
            field: "series".to_string(),
            mode: FieldPolicyMode::Open,
            allowed_kinds: Some(vec![FieldSourceKind::Ai]),
        },
        None,
    ));
    assert_eq!(bad.details["reason"], "not_allowed");
    let unknown = expect_api_error(admin.admin_field_policy_get(&GetFieldPolicyParams {
        field: "collections".to_string(),
    }));
    assert_eq!(unknown.details["reason"], "unknown_field");

    admin
        .admin_maintenance_pause_index(None)
        .expect("pause index");
    let terms = admin.admin_controlled_terms_list().expect("terms");
    assert!(terms.terms.iter().any(|term| term.canonical == "灰白"));
    let updated_term = admin
        .admin_controlled_terms_set(
            &ControlledTermSetParams {
                canonical: "受击反馈".to_string(),
                aliases: vec!["hit feedback".to_string(), "impact feedback".to_string()],
            },
            Some("term-1"),
        )
        .expect("term set");
    assert_eq!(updated_term.term.canonical, "受击反馈");
    let conflict = expect_api_error(admin.admin_controlled_terms_set(
        &ControlledTermSetParams {
            canonical: "新词".to_string(),
            aliases: vec!["gray".to_string()],
        },
        None,
    ));
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(conflict.details["canonical"], "灰白");
    let invalid_alias = expect_api_error(admin.admin_controlled_terms_set(
        &ControlledTermSetParams {
            canonical: "新词".to_string(),
            aliases: vec!["新词".to_string()],
        },
        None,
    ));
    assert_eq!(invalid_alias.code, ErrorCode::InvalidRequest);
    let db = open_db(&workspace.library);
    let reconcile: String = db
        .query_row(
            "SELECT value FROM settings WHERE key = 'search_documents_reconcile'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(reconcile, "true");
    admin
        .admin_maintenance_resume_index(None)
        .expect("resume index");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let reconcile: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'search_documents_reconcile'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        if reconcile != "true" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "search index reconcile did not finish"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    // Import a private session job and a public admin job.
    let admin_job = {
        let plan = admin
            .assets_import_plan(
                &ImportPlanParams {
                    root_id: Some(root_id.clone()),
                    manifest: ImportManifest {
                        items: vec![ImportManifestItem {
                            source: SampleCode::D.relative_path().to_string(),
                            files: None,
                            metadata: Some(MetadataFields::default()),
                            frame_structure: Some(single_structure()),
                            placement: None,
                        }],
                    },
                    upload_id: None,
                    preview_options: None,
                },
                None,
            )
            .expect("plan");
        let commit = admin
            .assets_import_commit(
                &ImportCommitParams {
                    draft_id: plan.draft_id,
                },
                None,
            )
            .expect("commit");
        wait_job(&mut admin, &commit.job_id);
        commit.job_id
    };
    let session_job = {
        let session_plan = session
            .client
            .assets_import_plan(
                &ImportPlanParams {
                    root_id: Some(root_id.clone()),
                    manifest: ImportManifest {
                        items: vec![ImportManifestItem {
                            source: SampleCode::A.relative_path().to_string(),
                            files: None,
                            metadata: Some(MetadataFields::default()),
                            frame_structure: Some(single_structure()),
                            placement: None,
                        }],
                    },
                    upload_id: None,
                    preview_options: None,
                },
                None,
            )
            .expect("session plan");
        // A session-owned draft is not visible to admin; commit with the same session.
        let commit = session
            .client
            .assets_import_commit(
                &ImportCommitParams {
                    draft_id: session_plan.draft_id,
                },
                None,
            )
            .expect("session commit");
        wait_job(&mut admin, &commit.job_id);
        commit.job_id
    };
    let mut other = issue_session(
        &mut admin,
        &workspace.runtime,
        PrincipalKind::Ai,
        "ai-other",
        CapabilityTier::ReadOnly,
    );

    let all = admin
        .jobs_list(&JobsListParams::default())
        .expect("admin jobs list");
    assert_eq!(all.jobs.len(), 2);
    assert!(all.jobs.iter().any(|job| job.job_id == admin_job));
    assert!(all.jobs.iter().any(|job| job.job_id == session_job));
    let visible_to_other = other
        .client
        .jobs_list(&JobsListParams::default())
        .expect("other jobs list");
    assert_eq!(visible_to_other.jobs.len(), 1);
    assert_eq!(visible_to_other.jobs[0].job_id, admin_job);
    let visible_to_session = session
        .client
        .jobs_list(&JobsListParams::default())
        .expect("session jobs list");
    assert_eq!(visible_to_session.jobs.len(), 2);

    let paged = admin
        .jobs_list(&JobsListParams {
            status: None,
            kind: None,
            limit: Some(1),
            cursor: None,
        })
        .expect("jobs page1");
    assert_eq!(paged.jobs.len(), 1);
    assert!(paged.has_more);
    let cursor = paged.next_cursor.clone().expect("cursor");
    let page2 = admin
        .jobs_list(&JobsListParams {
            status: None,
            kind: None,
            limit: Some(1),
            cursor: Some(cursor.clone()),
        })
        .expect("jobs page2");
    assert_eq!(page2.jobs.len(), 1);
    assert_ne!(page2.jobs[0].job_id, paged.jobs[0].job_id);
    let filtered = admin
        .jobs_list(&JobsListParams {
            status: Some(JobStatus::Succeeded),
            kind: Some(JobKind::ImportCommit),
            limit: None,
            cursor: None,
        })
        .expect("jobs filtered");
    assert_eq!(filtered.jobs.len(), 2);
    let bad_cursor = expect_api_error(admin.jobs_list(&JobsListParams {
        status: Some(JobStatus::Succeeded),
        kind: None,
        limit: Some(1),
        cursor: Some(cursor.clone()),
    }));
    assert_eq!(bad_cursor.details["reason"], "invalid_cursor");
    let bad_limit = expect_api_error(admin.jobs_list(&JobsListParams {
        status: None,
        kind: None,
        limit: Some(0),
        cursor: None,
    }));
    assert_eq!(bad_limit.code, ErrorCode::InvalidRequest);

    // Perform a metadata write as the AI session, then read audit events.
    // Find one imported asset via search.
    let search = admin
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters::default(),
            limit: Some(50),
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search");
    let asset_id = search.items[0].asset_id.clone();
    let asset_rev = get_asset(&mut admin, &asset_id).metadata.revision;
    session
        .client
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![update_item(
                    &asset_id,
                    asset_rev,
                    MetadataPatch {
                        summary: Some("审计摘要".to_string()),
                        ..MetadataPatch::default()
                    },
                )],
            },
            Some("audit-write"),
        )
        .expect("session write");

    let by_asset = admin
        .admin_audit_read(&AuditReadParams {
            asset_id: Some(asset_id.clone()),
            ..AuditReadParams::default()
        })
        .expect("audit by asset");
    assert!(!by_asset.events.is_empty());
    assert!(
        by_asset
            .events
            .iter()
            .all(|event| event.resource.as_deref() == Some(&format!("asset:{asset_id}")))
    );
    assert!(by_asset.events.iter().any(|event| {
        event.command == "assets.update_metadata"
            && event.session_id.as_deref() == Some(session.session_id.as_str())
            && event
                .principal
                .as_ref()
                .is_some_and(|principal| principal.kind == ActorKind::Ai)
    }));
    let by_session = admin
        .admin_audit_read(&AuditReadParams {
            session_id: Some(session.session_id.clone()),
            command: Some("assets.update_metadata".to_string()),
            result: Some(AuditOutcome::Ok),
            ..AuditReadParams::default()
        })
        .expect("audit by session");
    assert_eq!(by_session.events.len(), 1);
    let event = &by_session.events[0];
    assert_eq!(event.command, "assets.update_metadata");
    assert_eq!(event.result, AuditOutcome::Ok);
    assert_eq!(event.detail["changed_fields"], json!(["summary"]));
    let detail_text = serde_json::to_string(&event.detail).unwrap();
    assert!(!detail_text.contains("审计摘要"));

    let paged_audit = admin
        .admin_audit_read(&AuditReadParams {
            limit: Some(1),
            ..AuditReadParams::default()
        })
        .expect("audit page");
    assert_eq!(paged_audit.events.len(), 1);
    assert!(paged_audit.has_more);
    let next = admin
        .admin_audit_read(&AuditReadParams {
            after_seq: Some(paged_audit.next_seq),
            limit: Some(1),
            ..AuditReadParams::default()
        })
        .expect("audit next");
    assert_eq!(next.events.len(), 1);
    assert!(next.events[0].seq > paged_audit.events[0].seq);

    let read_audits = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.audit.read".to_string()),
            ..AuditReadParams::default()
        })
        .expect("audit read audits");
    assert!(!read_audits.events.is_empty());
    assert!(read_audits.events.iter().all(|event| {
        event.principal.as_ref().is_some_and(|principal| {
            principal.kind == ActorKind::Human && principal.id == "local-admin"
        })
    }));
    assert!(read_audits.events[0].detail.get("returned").is_some());
    assert!(read_audits.events[0].detail.get("events").is_none());

    proc.stop();
}

// ---------------------------------------------------------------------------
// tag promotion, suggestions and version invalidation
// ---------------------------------------------------------------------------

#[test]
fn tag_promotion_suggestions_review_revert_and_invalidation() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let stub = StubServer::start();
    configure_semantic_provider(&mut admin, &stub);
    let mut human = issue_session(
        &mut admin,
        &workspace.runtime,
        PrincipalKind::Human,
        "human-promo",
        CapabilityTier::MetadataWrite,
    )
    .client;

    let asset = import_static(
        &mut admin,
        &root_id,
        SampleCode::D.relative_path(),
        MetadataFields {
            title: Some("特效素材".to_string()),
            tags: vec!["已有".to_string()],
            ..MetadataFields::default()
        },
    );
    let asset2 = import_static(
        &mut admin,
        &root_id,
        SampleCode::A.relative_path(),
        MetadataFields::default(),
    );

    // Default promotion policy is disabled; enabling requires valid confidence.
    let policy = admin.admin_tag_promotion_get().expect("promotion get");
    assert!(!policy.enabled);
    assert_eq!(policy.min_confidence, 0.8);
    let bad = expect_api_error(admin.admin_tag_promotion_set(
        &TagPromotionSetParams {
            enabled: None,
            min_confidence: Some(1.5),
        },
        None,
    ));
    assert_eq!(bad.code, ErrorCode::InvalidRequest);
    admin
        .admin_tag_promotion_set(
            &TagPromotionSetParams {
                enabled: Some(true),
                min_confidence: Some(0.8),
            },
            Some("promo-policy"),
        )
        .expect("promotion set");

    let batch = admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind: TaskKind::SemanticAnalysis,
                asset_ids: Some(vec![asset.asset_id.clone(), asset2.asset_id.clone()]),
                asset_class: None,
                collection_id: None,
                retry_failed: None,
            },
            Some("promo-batch"),
        )
        .expect("analysis submit");
    let job = wait_job(&mut admin, &batch.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "job: {job:?}");

    let promoted = get_asset(&mut admin, &asset.asset_id);
    assert_eq!(
        promoted.metadata.fields.tags,
        vec![
            "已有".to_string(),
            "向上爆发".to_string(),
            "灰白".to_string()
        ]
    );
    assert_eq!(promoted.metadata.revision, 2);
    let source = promoted.metadata.field_sources.get("tags").unwrap();
    assert_eq!(source.kind, FieldSourceKind::System);
    assert_eq!(source.policy.as_deref(), Some("tag_promotion"));
    assert_eq!(
        source.promotion_batch.as_deref(),
        Some(batch.job_id.as_str())
    );
    assert_eq!(
        source.based_on_version_id.as_deref(),
        Some(asset.version_id.as_str())
    );
    assert_eq!(source.review_status, Some(ReviewStatus::Unreviewed));

    let records = admin
        .admin_tag_promotion_list(&TagPromotionListParams {
            batch_key: Some(batch.job_id.clone()),
            asset_id: Some(asset.asset_id.clone()),
        })
        .expect("promotion list");
    assert_eq!(records.promotions.len(), 1);
    let record = &records.promotions[0];
    assert_eq!(record.asset_id, asset.asset_id);
    assert_eq!(record.from_revision, 1);
    assert_eq!(record.to_revision, 2);
    assert_eq!(record.tags, vec!["向上爆发", "灰白"]);
    assert_eq!(record.provider_id, "stub");
    assert!(record.reverted_at.is_none());

    // Suggestions expose the effective semantic suggestion without counting
    // as authoritative fields.
    let with_suggestions = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: Some(true),
        })
        .expect("get suggestions")
        .items
        .remove(0);
    let suggestions = with_suggestions.suggestions.expect("suggestions");
    let semantic = suggestions.semantic.expect("semantic");
    assert_eq!(semantic.summary.as_deref(), Some("stub semantic summary"));
    assert_eq!(semantic.coverage, SuggestionCoverageState::Full);
    assert!(!semantic.frames_seen.is_empty());
    assert_eq!(suggestions.source.unwrap().provider_id, "stub");

    // Review accepts the promoted tag source while keeping policy metadata.
    let reviewed = human
        .assets_review_metadata(
            &ReviewMetadataParams {
                dry_run: None,
                atomic: None,
                items: vec![ReviewMetadataItem {
                    asset_id: asset2.asset_id.clone(),
                    expected_metadata_revision: get_asset(&mut admin, &asset2.asset_id)
                        .metadata
                        .revision,
                    fields: vec!["tags".to_string()],
                }],
            },
            None,
        )
        .expect("review promoted tags");
    assert_eq!(reviewed.items[0].status, ReviewItemStatus::Reviewed);

    // Explicit rewrite on asset2 keeps its tags across a version change and
    // only retires the old promotion records.
    let rev_asset2 = get_asset(&mut admin, &asset2.asset_id).metadata.revision;
    admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![update_item(
                    &asset2.asset_id,
                    rev_asset2,
                    MetadataPatch {
                        tags_add: Some(vec!["额外".to_string()]),
                        ..MetadataPatch::default()
                    },
                )],
            },
            None,
        )
        .expect("rewrite tags on asset2");
    let rewritten = get_asset(&mut admin, &asset2.asset_id);
    assert_eq!(
        rewritten.metadata.field_sources["tags"].kind,
        FieldSourceKind::Admin
    );
    assert!(rewritten.metadata.field_sources["tags"].policy.is_none());

    // Replace content on both assets creates new versions; asset1 loses its
    // promoted tags, asset2 keeps its explicitly rewritten tags.
    admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset.asset_id.clone(),
                expected_version: asset.version_id.clone(),
                root_id: Some(root_id.clone()),
                source: SampleCode::D.relative_path().to_string(),
                files: None,
                frame_structure: None,
                dry_run: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace asset1");
    admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset2.asset_id.clone(),
                expected_version: asset2.version_id.clone(),
                root_id: Some(root_id.clone()),
                source: SampleCode::A.relative_path().to_string(),
                files: None,
                frame_structure: None,
                dry_run: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace asset2");
    let invalidated = get_asset(&mut admin, &asset.asset_id);
    assert_eq!(invalidated.metadata.fields.tags, vec!["已有".to_string()]);
    let invalidated_source = &invalidated.metadata.field_sources["tags"];
    assert_eq!(
        invalidated_source.policy.as_deref(),
        Some("tag_promotion_invalidate")
    );
    assert_eq!(
        invalidated_source.review_status,
        Some(ReviewStatus::Accepted)
    );
    let kept = get_asset(&mut admin, &asset2.asset_id);
    assert!(kept.metadata.fields.tags.contains(&"额外".to_string()));
    assert!(kept.metadata.fields.tags.contains(&"向上爆发".to_string()));
    let after_records = admin
        .admin_tag_promotion_list(&TagPromotionListParams {
            batch_key: Some(batch.job_id.clone()),
            asset_id: None,
        })
        .expect("promotion records after replace");
    assert!(
        after_records
            .promotions
            .iter()
            .all(|record| record.reverted_at.is_some())
    );

    // Batch rollback on a fresh promotion.
    let asset3 = import_static(
        &mut admin,
        &root_id,
        SampleCode::B.relative_path(),
        MetadataFields {
            title: Some("回滚素材".to_string()),
            ..MetadataFields::default()
        },
    );
    let batch3 = admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind: TaskKind::SemanticAnalysis,
                asset_ids: Some(vec![asset3.asset_id.clone()]),
                asset_class: None,
                collection_id: None,
                retry_failed: None,
            },
            Some("promo-batch3"),
        )
        .expect("batch3");
    let job3 = wait_job(&mut admin, &batch3.job_id);
    assert_eq!(job3.status, JobStatus::Succeeded);
    let before_revert = get_asset(&mut admin, &asset3.asset_id);
    assert!(
        before_revert
            .metadata
            .fields
            .tags
            .contains(&"向上爆发".to_string())
    );
    let dry_revert = admin
        .admin_tag_promotion_revert(
            &TagPromotionRevertParams {
                batch_key: batch3.job_id.clone(),
                dry_run: Some(true),
            },
            None,
        )
        .expect("revert dry");
    assert_eq!(
        dry_revert.items[0].status,
        TagPromotionRevertItemStatus::WouldRevert
    );
    assert_eq!(dry_revert.items[0].removed_tags, vec!["向上爆发", "灰白"]);
    let reverted = admin
        .admin_tag_promotion_revert(
            &TagPromotionRevertParams {
                batch_key: batch3.job_id.clone(),
                dry_run: None,
            },
            Some("revert-batch3"),
        )
        .expect("revert");
    assert_eq!(
        reverted.items[0].status,
        TagPromotionRevertItemStatus::Reverted
    );
    assert_eq!(reverted.items[0].removed_tags, vec!["向上爆发", "灰白"]);
    let after_revert = get_asset(&mut admin, &asset3.asset_id);
    assert!(after_revert.metadata.fields.tags.is_empty());
    assert_eq!(
        after_revert.metadata.field_sources["tags"].kind,
        FieldSourceKind::Admin
    );
    let unknown_batch = expect_api_error(admin.admin_tag_promotion_revert(
        &TagPromotionRevertParams {
            batch_key: "no-such-batch".to_string(),
            dry_run: None,
        },
        None,
    ));
    assert_eq!(unknown_batch.code, ErrorCode::NotFound);

    proc.stop();
}

// ---------------------------------------------------------------------------
// schema v10 -> v11 migration
// ---------------------------------------------------------------------------

#[test]
fn schema_v10_migrates_to_v11_with_default_policies_and_backup() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let asset = import_static(
        &mut admin,
        &root_id,
        SampleCode::D.relative_path(),
        MetadataFields {
            title: Some("迁移素材".to_string()),
            tags: vec!["灰白".to_string()],
            ..MetadataFields::default()
        },
    );
    proc.stop();

    {
        let db = open_db(&workspace.library);
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS collection_members;
             DROP TABLE IF EXISTS collections;
             DROP TABLE IF EXISTS asset_relations;
             DROP TABLE IF EXISTS tag_promotions;
             DROP TABLE IF EXISTS field_policies;
             DELETE FROM settings WHERE key = 'tag_promotion_policy';
             DROP TABLE IF EXISTS upload_files;
             DROP TABLE IF EXISTS upload_sessions;
             DROP TABLE IF EXISTS tag_promotion_tags;
             ALTER TABLE import_drafts DROP COLUMN upload_id;
             ALTER TABLE import_drafts DROP COLUMN source_kind;
             ALTER TABLE assets DROP COLUMN trashed_at_epoch;
             DELETE FROM settings WHERE key IN ('trash_retention_seconds', 'retention_updated_at');
             DROP TABLE IF EXISTS candidate_items;
             DROP TABLE IF EXISTS candidate_sets;
             DROP TABLE IF EXISTS job_history;
             ALTER TABLE jobs DROP COLUMN cancel_requested_at;
             ALTER TABLE jobs DROP COLUMN cancel_reason;
             DROP TABLE IF EXISTS analysis_index_heads;
             DROP INDEX IF EXISTS idx_analysis_units_active_target;
             DROP INDEX IF EXISTS idx_analysis_units_queued_scope;
             ALTER TABLE analysis_providers DROP COLUMN deployment;
             ALTER TABLE analysis_providers DROP COLUMN local_capabilities_json;
             ALTER TABLE analysis_providers DROP COLUMN shared_image_text_space;
             ALTER TABLE analysis_units DROP COLUMN provider_pinned;
             ALTER TABLE analysis_outbound_log DROP COLUMN external;
             ALTER TABLE analysis_usage DROP COLUMN external;
             DROP TABLE IF EXISTS asset_rights_history;
             DROP TABLE IF EXISTS asset_rights;
             DROP TABLE IF EXISTS access_rules;
             DELETE FROM settings WHERE key = \'access_generation\';
             DROP TABLE IF EXISTS content_units;
             DROP TABLE IF EXISTS content_profiles;
             DROP TABLE IF EXISTS media_frames;
             DROP TABLE IF EXISTS timed_tracks;
             DROP TABLE IF EXISTS media_checkpoints;
             CREATE TABLE assets_downgraded AS SELECT * FROM assets;
             CREATE UNIQUE INDEX idx_assets_downgraded_pk ON assets_downgraded(asset_id);
             DROP TABLE assets;
             ALTER TABLE assets_downgraded RENAME TO assets;
             CREATE INDEX IF NOT EXISTS idx_assets_lifecycle ON assets(lifecycle, purge_after_epoch);
             CREATE INDEX IF NOT EXISTS idx_assets_current_version ON assets(current_version_id);
             DROP TABLE IF EXISTS asset_classes;
             ALTER TABLE version_file_refs DROP COLUMN relative_path;
             ALTER TABLE search_documents DROP COLUMN content_json;
             DELETE FROM settings WHERE key = 'search_documents_reconcile';
             DELETE FROM analysis_policies WHERE task_kind = 'transcription';
             DROP TABLE IF EXISTS transfer_receipts;
             DROP TABLE IF EXISTS conflict_decisions;
             DELETE FROM settings WHERE key = 'event_stream_epoch';
             DELETE FROM schema_migrations WHERE version IN (11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23);",
        )
        .expect("downgrade schema to v10");
    }
    let meta_path = workspace.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(10);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();

    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    assert_eq!(
        admin
            .server_info()
            .expect("server info")
            .library_schema_version,
        23
    );
    let backups: Vec<PathBuf> = fs::read_dir(workspace.library.join("backups"))
        .expect("backups")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    assert_eq!(backups.len(), 1);
    assert!(
        backups[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("migration-v10-to-v23-")
    );

    let policies = admin.admin_field_policy_list().expect("policies");
    assert_eq!(policies.policies.len(), 10);
    assert!(
        policies
            .policies
            .iter()
            .all(|policy| policy.mode == FieldPolicyMode::Open)
    );
    let promotion = admin.admin_tag_promotion_get().expect("promotion policy");
    assert!(!promotion.enabled);
    assert_eq!(promotion.min_confidence, 0.8);
    let preserved = get_asset(&mut admin, &asset.asset_id);
    assert_eq!(preserved.metadata.fields.title.as_deref(), Some("迁移素材"));
    assert_eq!(preserved.metadata.fields.tags, vec!["灰白".to_string()]);
    assert!(
        admin
            .collections_list(&CollectionsListParams::default())
            .expect("collections")
            .collections
            .is_empty()
    );

    proc.stop();
}

// ---------------------------------------------------------------------------
// multi-batch tag promotion attribution, rollback and invalidation
// ---------------------------------------------------------------------------

#[test]
fn tag_promotion_multi_batch_ownership_rollback_and_invalidation() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let stub = StubServer::start();
    configure_semantic_provider_version(&mut admin, &stub, "tag-batch-1");
    admin
        .admin_tag_promotion_set(
            &TagPromotionSetParams {
                enabled: Some(true),
                min_confidence: Some(0.8),
            },
            None,
        )
        .expect("promotion set");
    let human = issue_session(
        &mut admin,
        &workspace.runtime,
        PrincipalKind::Human,
        "human-rewrite",
        CapabilityTier::MetadataWrite,
    );
    let mut human = human.client;

    let grid_spec = samples::sample_frame_structure(SampleCode::A);
    let items: Vec<ImportManifestItem> = (0..5)
        .map(|index| ImportManifestItem {
            source: SampleCode::A.relative_path().to_string(),
            files: None,
            metadata: Some(MetadataFields {
                title: Some(format!("批次素材{index}")),
                ..MetadataFields::default()
            }),
            frame_structure: Some(grid_spec.clone()),
            placement: None,
        })
        .collect();
    let imported = import_items(&mut admin, &root_id, items);
    let a = imported[0].asset_id.clone();
    let b = imported[1].asset_id.clone();
    let c = imported[2].asset_id.clone();
    let d = imported[3].asset_id.clone();
    let e = imported[4].asset_id.clone();

    let submit_semantic = |admin: &mut ApiClient, asset_id: &str| -> String {
        let result = admin
            .analysis_batch_submit(
                &AnalysisBatchParams {
                    task_kind: TaskKind::SemanticAnalysis,
                    asset_ids: Some(vec![asset_id.to_string()]),
                    asset_class: None,
                    collection_id: None,
                    retry_failed: None,
                },
                None,
            )
            .expect("semantic submit");
        let job = wait_job(admin, &result.job_id);
        assert_eq!(job.status, JobStatus::Succeeded, "job: {job:?}");
        result.job_id
    };

    let mut first_batch = HashMap::new();
    let mut second_batch = HashMap::new();
    for asset_id in [&a, &b, &c, &d, &e] {
        let job_id = submit_semantic(&mut admin, asset_id);
        first_batch.insert(asset_id.clone(), job_id);
    }
    for asset_id in [&a, &b, &c, &d, &e] {
        let asset = get_asset(&mut admin, asset_id);
        assert_eq!(asset.metadata.fields.tags, vec!["灰白".to_string()]);
        let source = asset
            .metadata
            .field_sources
            .get("tags")
            .expect("tags source");
        assert_eq!(source.policy.as_deref(), Some("tag_promotion"));
        assert_eq!(
            source.promotion_batch.as_deref(),
            first_batch.get(asset_id).map(String::as_str)
        );
    }

    // Explicit human rewrite between two batches takes over the existing tag.
    let current_e = get_asset(&mut admin, &e);
    let rewritten = human
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![UpdateMetadataItem {
                    asset_id: e.clone(),
                    expected_metadata_revision: current_e.metadata_revision,
                    expected_version: Some(current_e.current_version_id.clone()),
                    mode: None,
                    patch: MetadataPatch {
                        tags_add: Some(vec!["额外".to_string()]),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("explicit rewrite");
    assert!(rewritten.items[0].applied);
    let current_e = get_asset(&mut admin, &e);
    assert_eq!(
        current_e.metadata.fields.tags,
        vec!["灰白".to_string(), "额外".to_string()]
    );
    assert_eq!(
        current_e.metadata.field_sources["tags"].kind,
        FieldSourceKind::Human
    );
    assert!(current_e.metadata.field_sources["tags"].policy.is_none());

    configure_semantic_provider_version(&mut admin, &stub, "tag-batch-2");
    for asset_id in [&a, &b, &d, &e] {
        let job_id = submit_semantic(&mut admin, asset_id);
        second_batch.insert(asset_id.clone(), job_id);
    }
    for asset_id in [&a, &b, &d] {
        let asset = get_asset(&mut admin, asset_id);
        assert_eq!(
            asset.metadata.fields.tags,
            vec!["灰白".to_string(), "向上爆发".to_string()]
        );
        assert_eq!(
            asset.metadata.field_sources["tags"]
                .promotion_batch
                .as_deref(),
            second_batch.get(asset_id).map(String::as_str)
        );
    }
    let rewritten_e = get_asset(&mut admin, &e);
    assert_eq!(
        rewritten_e.metadata.fields.tags,
        vec![
            "灰白".to_string(),
            "额外".to_string(),
            "向上爆发".to_string()
        ]
    );
    assert_eq!(
        rewritten_e.metadata.field_sources["tags"].policy.as_deref(),
        Some("tag_promotion")
    );
    let records_a = admin
        .admin_tag_promotion_list(&TagPromotionListParams {
            batch_key: None,
            asset_id: Some(a.clone()),
        })
        .expect("promotion records");
    assert_eq!(records_a.promotions.len(), 2);
    assert_eq!(records_a.promotions[0].tags, vec!["灰白".to_string()]);
    assert_eq!(records_a.promotions[1].tags, vec!["向上爆发".to_string()]);

    // Version change invalidates every still-owned promoted tag of both
    // batches and retires both records.
    let asset_a = get_asset(&mut admin, &a);
    let mut spec = grid_spec.clone();
    spec.sequences.as_mut().unwrap()[0].fps = Some(24.0);
    admin
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: a.clone(),
                expected_version: asset_a.current_version_id.clone(),
                frame_structure: spec.clone(),
                dry_run: None,
            },
            None,
        )
        .expect("fps update a");
    let invalidated_a = get_asset(&mut admin, &a);
    assert!(invalidated_a.metadata.fields.tags.is_empty());
    assert_eq!(
        invalidated_a.metadata.field_sources["tags"]
            .policy
            .as_deref(),
        Some("tag_promotion_invalidate")
    );
    let records_a = admin
        .admin_tag_promotion_list(&TagPromotionListParams {
            batch_key: None,
            asset_id: Some(a.clone()),
        })
        .expect("records after invalidation");
    assert!(
        records_a
            .promotions
            .iter()
            .all(|record| record.reverted_at.is_some())
    );
    let by_tag = admin
        .assets_search(&SearchParams {
            filters: SearchFilters {
                tags: Some(vec!["灰白".to_string()]),
                ..SearchFilters::default()
            },
            ..SearchParams::default()
        })
        .expect("tag search");
    assert!(by_tag.items.iter().all(|card| card.asset_id != a));

    // Rollback order 1 then 2 on b removes exactly one batch's tags at a time.
    let revert_b1 = admin
        .admin_tag_promotion_revert(
            &TagPromotionRevertParams {
                batch_key: first_batch[&b].clone(),
                dry_run: None,
            },
            None,
        )
        .expect("revert b batch 1");
    let item = revert_b1
        .items
        .iter()
        .find(|item| item.asset_id == b)
        .expect("b item");
    assert_eq!(item.status, TagPromotionRevertItemStatus::Reverted);
    assert_eq!(item.removed_tags, vec!["灰白".to_string()]);
    assert_eq!(
        get_asset(&mut admin, &b).metadata.fields.tags,
        vec!["向上爆发".to_string()]
    );
    let revert_b2 = admin
        .admin_tag_promotion_revert(
            &TagPromotionRevertParams {
                batch_key: second_batch[&b].clone(),
                dry_run: None,
            },
            None,
        )
        .expect("revert b batch 2");
    let item = revert_b2
        .items
        .iter()
        .find(|item| item.asset_id == b)
        .expect("b item 2");
    assert_eq!(item.status, TagPromotionRevertItemStatus::Reverted);
    assert_eq!(item.removed_tags, vec!["向上爆发".to_string()]);
    assert!(get_asset(&mut admin, &b).metadata.fields.tags.is_empty());

    // Reverse order 2 then 1 on d.
    let revert_d2 = admin
        .admin_tag_promotion_revert(
            &TagPromotionRevertParams {
                batch_key: second_batch[&d].clone(),
                dry_run: None,
            },
            None,
        )
        .expect("revert d batch 2");
    let item = revert_d2
        .items
        .iter()
        .find(|item| item.asset_id == d)
        .expect("d item 2");
    assert_eq!(item.status, TagPromotionRevertItemStatus::Reverted);
    assert_eq!(item.removed_tags, vec!["向上爆发".to_string()]);
    assert_eq!(
        get_asset(&mut admin, &d).metadata.fields.tags,
        vec!["灰白".to_string()]
    );
    let revert_d1 = admin
        .admin_tag_promotion_revert(
            &TagPromotionRevertParams {
                batch_key: first_batch[&d].clone(),
                dry_run: None,
            },
            None,
        )
        .expect("revert d batch 1");
    let item = revert_d1
        .items
        .iter()
        .find(|item| item.asset_id == d)
        .expect("d item 1");
    assert_eq!(item.status, TagPromotionRevertItemStatus::Reverted);
    assert_eq!(item.removed_tags, vec!["灰白".to_string()]);
    assert!(get_asset(&mut admin, &d).metadata.fields.tags.is_empty());

    // Single-batch rollback is idempotent; repeating or using an unknown batch
    // stays well defined.
    let revert_c = admin
        .admin_tag_promotion_revert(
            &TagPromotionRevertParams {
                batch_key: first_batch[&c].clone(),
                dry_run: None,
            },
            Some("revert-c-single"),
        )
        .expect("revert c");
    let item = revert_c
        .items
        .iter()
        .find(|item| item.asset_id == c)
        .expect("c item");
    assert_eq!(item.status, TagPromotionRevertItemStatus::Reverted);
    assert_eq!(item.removed_tags, vec!["灰白".to_string()]);
    assert!(get_asset(&mut admin, &c).metadata.fields.tags.is_empty());
    let replay_c = admin
        .admin_tag_promotion_revert(
            &TagPromotionRevertParams {
                batch_key: first_batch[&c].clone(),
                dry_run: None,
            },
            Some("revert-c-single"),
        )
        .expect("replay c");
    assert_eq!(replay_c, revert_c);
    let already = admin
        .admin_tag_promotion_revert(
            &TagPromotionRevertParams {
                batch_key: first_batch[&c].clone(),
                dry_run: None,
            },
            None,
        )
        .expect("already reverted");
    assert_eq!(already.success_count, 0);
    assert!(already.items.is_empty());
    let unknown = expect_api_error(admin.admin_tag_promotion_revert(
        &TagPromotionRevertParams {
            batch_key: "no-such-batch".to_string(),
            dry_run: None,
        },
        None,
    ));
    assert_eq!(unknown.code, ErrorCode::NotFound);

    // e: tags explicitly rewritten before the second batch stay across a
    // version change; only the second batch's still-owned tag is removed.
    let asset_e = get_asset(&mut admin, &e);
    admin
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: e.clone(),
                expected_version: asset_e.current_version_id.clone(),
                frame_structure: spec,
                dry_run: None,
            },
            None,
        )
        .expect("fps update e");
    let invalidated_e = get_asset(&mut admin, &e);
    assert_eq!(
        invalidated_e.metadata.fields.tags,
        vec!["灰白".to_string(), "额外".to_string()]
    );
    let records_e = admin
        .admin_tag_promotion_list(&TagPromotionListParams {
            batch_key: None,
            asset_id: Some(e.clone()),
        })
        .expect("records e");
    assert_eq!(records_e.promotions.len(), 2);
    assert!(
        records_e
            .promotions
            .iter()
            .all(|record| record.reverted_at.is_some())
    );

    proc.stop();
}

// ---------------------------------------------------------------------------
// schema v12 -> v13 migration
// ---------------------------------------------------------------------------

#[test]
fn schema_v12_migrates_to_v13_with_tag_ownership_backfill() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let imported = import_items(
        &mut admin,
        &root_id,
        vec![ImportManifestItem {
            source: SampleCode::A.relative_path().to_string(),
            files: None,
            metadata: Some(MetadataFields {
                title: Some("迁移晋升素材".to_string()),
                ..MetadataFields::default()
            }),
            frame_structure: Some(samples::sample_frame_structure(SampleCode::A)),
            placement: None,
        }],
    );
    let asset_id = imported[0].asset_id.clone();
    let version_id = imported[0].version_id.clone();
    proc.stop();

    let at = "2026-12-19T10:00:00Z";
    let source_json = json!({
        "kind": "system",
        "written_at": at,
        "based_on_version_id": version_id,
        "review_status": "unreviewed",
        "policy": "tag_promotion",
        "promotion_batch": "legacy-batch"
    })
    .to_string();
    {
        let db = open_db(&workspace.library);
        db.execute(
            "UPDATE assets SET tags_json = ?1, metadata_revision = 2 WHERE asset_id = ?2",
            rusqlite::params![json!(["灰白"]).to_string(), asset_id],
        )
        .expect("seed tags");
        db.execute(
            "INSERT OR REPLACE INTO metadata_field_sources(asset_id, field, source_json)
             VALUES (?1, 'tags', ?2)",
            rusqlite::params![asset_id, source_json],
        )
        .expect("seed source");
        db.execute(
            "INSERT INTO metadata_history(asset_id, revision, at, source_json, changes_json)
             VALUES (?1, 2, ?2, ?3, ?4)",
            rusqlite::params![
                asset_id,
                at,
                source_json,
                json!([{"field": "tags", "before": null, "after": ["灰白"]}]).to_string()
            ],
        )
        .expect("seed history");
        db.execute(
            "INSERT INTO tag_promotions(
                batch_key, asset_id, version_id, from_revision, to_revision, tags_json,
                source_json, created_at
             ) VALUES ('legacy-batch', ?1, ?2, 1, 2, ?3, '{}', ?4)",
            rusqlite::params![asset_id, version_id, json!(["灰白"]).to_string(), at],
        )
        .expect("seed promotion");
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS tag_promotion_tags;
             DROP TABLE IF EXISTS candidate_items;
             DROP TABLE IF EXISTS candidate_sets;
             DROP TABLE IF EXISTS job_history;
             ALTER TABLE jobs DROP COLUMN cancel_requested_at;
             ALTER TABLE jobs DROP COLUMN cancel_reason;
             DROP TABLE IF EXISTS analysis_index_heads;
             DROP INDEX IF EXISTS idx_analysis_units_active_target;
             DROP INDEX IF EXISTS idx_analysis_units_queued_scope;
             ALTER TABLE analysis_providers DROP COLUMN deployment;
             ALTER TABLE analysis_providers DROP COLUMN local_capabilities_json;
             ALTER TABLE analysis_providers DROP COLUMN shared_image_text_space;
             ALTER TABLE analysis_units DROP COLUMN provider_pinned;
             ALTER TABLE analysis_outbound_log DROP COLUMN external;
             ALTER TABLE analysis_usage DROP COLUMN external;
             DROP TABLE IF EXISTS asset_rights_history;
             DROP TABLE IF EXISTS asset_rights;
             DROP TABLE IF EXISTS access_rules;
             DELETE FROM settings WHERE key = \'access_generation\';
             DROP TABLE IF EXISTS content_units;
             DROP TABLE IF EXISTS content_profiles;
             DROP TABLE IF EXISTS media_frames;
             DROP TABLE IF EXISTS timed_tracks;
             DROP TABLE IF EXISTS media_checkpoints;
             CREATE TABLE assets_downgraded AS SELECT * FROM assets;
             CREATE UNIQUE INDEX idx_assets_downgraded_pk ON assets_downgraded(asset_id);
             DROP TABLE assets;
             ALTER TABLE assets_downgraded RENAME TO assets;
             CREATE INDEX IF NOT EXISTS idx_assets_lifecycle ON assets(lifecycle, purge_after_epoch);
             CREATE INDEX IF NOT EXISTS idx_assets_current_version ON assets(current_version_id);
             DROP TABLE IF EXISTS asset_classes;
             ALTER TABLE version_file_refs DROP COLUMN relative_path;
             ALTER TABLE search_documents DROP COLUMN content_json;
             DELETE FROM settings WHERE key = 'search_documents_reconcile';
             DELETE FROM analysis_policies WHERE task_kind = 'transcription';
             DROP TABLE IF EXISTS transfer_receipts;
             DROP TABLE IF EXISTS conflict_decisions;
             DELETE FROM settings WHERE key = 'event_stream_epoch';
             DELETE FROM schema_migrations WHERE version IN (13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23);",
        )
        .expect("downgrade schema to v12");
    }
    let meta_path = workspace.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(12);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();

    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    assert_eq!(
        admin.server_info().expect("info").library_schema_version,
        23
    );
    let backups: Vec<PathBuf> = fs::read_dir(workspace.library.join("backups"))
        .expect("backups")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    assert_eq!(backups.len(), 1);
    let backup_name = backups[0]
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    assert!(
        backup_name.starts_with("migration-v12-to-v23-"),
        "{backup_name}"
    );
    {
        let db = open_db(&workspace.library);
        let ownership: Vec<(String, String, Option<String>, Option<String>)> = {
            let mut statement = db
                .prepare(
                    "SELECT tag, batch_key, taken_over_at, reverted_at
                     FROM tag_promotion_tags WHERE asset_id = ?1 ORDER BY promotion_id, tag",
                )
                .unwrap();
            statement
                .query_map(rusqlite::params![asset_id], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
        };
        assert_eq!(
            ownership,
            vec![("灰白".to_string(), "legacy-batch".to_string(), None, None)]
        );
    }
    let asset = get_asset(&mut admin, &asset_id);
    assert_eq!(asset.metadata.fields.tags, vec!["灰白".to_string()]);
    let mut spec = samples::sample_frame_structure(SampleCode::A);
    spec.sequences.as_mut().unwrap()[0].fps = Some(24.0);
    admin
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: asset_id.clone(),
                expected_version: asset.current_version_id.clone(),
                frame_structure: spec,
                dry_run: None,
            },
            None,
        )
        .expect("invalidate migrated promotion");
    let after = get_asset(&mut admin, &asset_id);
    assert!(after.metadata.fields.tags.is_empty());
    assert_eq!(
        after.metadata.field_sources["tags"].policy.as_deref(),
        Some("tag_promotion_invalidate")
    );
    let records = admin
        .admin_tag_promotion_list(&TagPromotionListParams {
            batch_key: Some("legacy-batch".to_string()),
            asset_id: Some(asset_id.clone()),
        })
        .expect("records");
    assert_eq!(records.promotions.len(), 1);
    assert!(records.promotions[0].reverted_at.is_some());
    proc.stop();
}
