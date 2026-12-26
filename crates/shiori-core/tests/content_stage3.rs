use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;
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

    fn start(library: &Path, runtime: &Path, log: &Path) -> (Self, ApiClient) {
        Self::start_env(library, runtime, log, &[])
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

fn issue_session(admin: &mut ApiClient, subject: &str, tier: CapabilityTier) -> IssueSessionResult {
    admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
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
        .expect("issue session")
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

fn wait_until(description: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if check() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timeout waiting for {description}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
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
        .items[0]
        .asset
        .clone()
        .expect("asset present")
}

fn single_spec() -> FrameStructureSpec {
    FrameStructureSpec {
        mode: FrameStructureMode::Single,
        grid: None,
        empty_keys: None,
        frames: None,
        sequences: None,
    }
}

fn manifest_item(
    source: &str,
    placement: Option<Placement>,
    frame_structure: FrameStructureSpec,
) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files: None,
        metadata: Some(MetadataFields {
            title: Some("阶段3测试".to_string()),
            ..MetadataFields::default()
        }),
        placement,
        frame_structure: Some(frame_structure),
    }
}

fn plan_params(
    root_id: Option<String>,
    upload_id: Option<String>,
    items: Vec<ImportManifestItem>,
    preview_options: Option<ImportPreviewOptions>,
) -> ImportPlanParams {
    ImportPlanParams {
        root_id,
        upload_id,
        manifest: ImportManifest { items },
        preview_options,
    }
}

fn import_single_via_root(admin: &mut ApiClient, root_id: &str, source: &str) -> ImportedAsset {
    let plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id.to_string()),
                None,
                vec![manifest_item(source, None, single_spec())],
                None,
            ),
            None,
        )
        .expect("plan");
    assert_eq!(plan.status, BatchStatus::Succeeded, "{plan:?}");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit");
    let job = wait_job(admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let result = match job.result.unwrap() {
        JobResult::ImportCommit(result) => result,
        other => panic!("unexpected job result {other:?}"),
    };
    let item = &result.items[0];
    ImportedAsset {
        asset_id: item.asset_id.clone().unwrap(),
        version_id: item.version_id.clone().unwrap(),
    }
}

fn import_static(admin: &mut ApiClient, root_id: &str, metadata: MetadataFields) -> ImportedAsset {
    let plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id.to_string()),
                None,
                vec![ImportManifestItem {
                    source: SampleCode::D.relative_path().to_string(),
                    files: None,
                    metadata: Some(metadata),
                    placement: None,
                    frame_structure: Some(single_spec()),
                }],
                None,
            ),
            None,
        )
        .expect("plan");
    assert_eq!(plan.status, BatchStatus::Succeeded, "{plan:?}");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit");
    let job = wait_job(admin, &commit.job_id);
    let result = match job.result.unwrap() {
        JobResult::ImportCommit(result) => result,
        other => panic!("unexpected job result {other:?}"),
    };
    let item = &result.items[0];
    ImportedAsset {
        asset_id: item.asset_id.clone().unwrap(),
        version_id: item.version_id.clone().unwrap(),
    }
}

fn import_static_at(
    admin: &mut ApiClient,
    root_id: &str,
    title: &str,
    placement_path: &str,
) -> ImportedAsset {
    let plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id.to_string()),
                None,
                vec![ImportManifestItem {
                    source: SampleCode::D.relative_path().to_string(),
                    files: None,
                    metadata: Some(MetadataFields {
                        title: Some(title.to_string()),
                        ..MetadataFields::default()
                    }),
                    placement: Some(Placement {
                        path: placement_path.to_string(),
                    }),
                    frame_structure: Some(single_spec()),
                }],
                None,
            ),
            None,
        )
        .expect("plan");
    assert_eq!(plan.status, BatchStatus::Succeeded, "{plan:?}");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit");
    let job = wait_job(admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let result = match job.result.unwrap() {
        JobResult::ImportCommit(result) => result,
        other => panic!("unexpected job result {other:?}"),
    };
    let item = &result.items[0];
    ImportedAsset {
        asset_id: item.asset_id.clone().unwrap(),
        version_id: item.version_id.clone().unwrap(),
    }
}

struct ImportedAsset {
    asset_id: String,
    version_id: String,
}

fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("png header");
        writer.write_image_data(rgba).expect("png data");
    }
    output
}

fn write_png(root: &Path, relative: &str, width: u32, height: u32, rgba: &[u8]) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, encode_png(width, height, rgba)).expect("write png");
}

fn empty_rgba(width: u32, height: u32) -> Vec<u8> {
    vec![0u8; (width as usize) * (height as usize) * 4]
}

fn fill_rect(rgba: &mut [u8], width: u32, x: u32, y: u32, w: u32, h: u32, color: [u8; 4]) {
    for row in y..y + h {
        for column in x..x + w {
            let index = ((row as usize) * (width as usize) + column as usize) * 4;
            rgba[index..index + 4].copy_from_slice(&color);
        }
    }
}

fn fill_description(
    client: &mut ApiClient,
    asset_id: &str,
    expected_revision: u64,
    expected_version: &str,
    text: &str,
    dry_run: bool,
) -> UpdateMetadataResult {
    client
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: dry_run.then_some(true),
                atomic: None,
                items: vec![UpdateMetadataItem {
                    asset_id: asset_id.to_string(),
                    expected_metadata_revision: expected_revision,
                    expected_version: Some(expected_version.to_string()),
                    mode: Some(MetadataUpdateMode::FillMissing),
                    patch: MetadataPatch {
                        description: Some(text.to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("fill description")
}

fn search_asset_ids(client: &mut ApiClient, query: &str) -> Vec<String> {
    client
        .assets_search(&SearchParams {
            query: Some(query.to_string()),
            ..SearchParams::default()
        })
        .expect("search")
        .items
        .into_iter()
        .map(|item| item.asset_id)
        .collect()
}

// ---------------------------------------------------------------------------
// Upload-session tests
// ---------------------------------------------------------------------------

fn upload_chunked(
    admin: &mut ApiClient,
    upload_id: &str,
    path: &str,
    bytes: &[u8],
) -> UploadPutResult {
    let max_chunk = 1_000_000usize;
    let mut offset = 0u64;
    let mut last = None;
    for chunk in bytes.chunks(max_chunk) {
        let encoded = base64::engine::general_purpose::STANDARD.encode(chunk);
        last = Some(
            admin
                .admin_upload_session_put(
                    &UploadPutParams {
                        upload_id: upload_id.to_string(),
                        path: path.to_string(),
                        offset,
                        data_base64: encoded,
                    },
                    None,
                )
                .expect("upload put"),
        );
        offset += chunk.len() as u64;
    }
    last.expect("non-empty data")
}

fn upload_file_from_path(admin: &mut ApiClient, upload_id: &str, path: &str, source: &Path) {
    let bytes = fs::read(source).expect("read source");
    upload_chunked(admin, upload_id, path, &bytes);
}

#[test]
fn upload_session_create_put_seal_cancel_list_and_errors() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let session = issue_session(&mut admin, "uploader", CapabilityTier::FullContentWrite);
    let other = issue_session(&mut admin, "other", CapabilityTier::FullContentWrite);

    // Missing session / invalid placement / invalid ttl.
    let missing = expect_api_error(admin.admin_upload_session_create(
        &CreateUploadSessionParams {
            session_id: Some(uuid::Uuid::new_v4().to_string()),
            target_placement: None,
            ttl_seconds: None,
        },
        None,
    ));
    assert_eq!(missing.code, ErrorCode::NotFound);
    let bad_path = expect_api_error(admin.admin_upload_session_create(
        &CreateUploadSessionParams {
            session_id: Some(session.session.session_id.clone()),
            target_placement: Some(Placement {
                path: "/bad//path".to_string(),
            }),
            ttl_seconds: None,
        },
        None,
    ));
    assert_eq!(bad_path.code, ErrorCode::InvalidRequest);
    assert_eq!(
        bad_path.details.get("reason").and_then(Value::as_str),
        Some("invalid_placement_path")
    );
    let bad_ttl = expect_api_error(admin.admin_upload_session_create(
        &CreateUploadSessionParams {
            session_id: Some(session.session.session_id.clone()),
            target_placement: None,
            ttl_seconds: Some(59),
        },
        None,
    ));
    assert_eq!(bad_ttl.code, ErrorCode::InvalidRequest);
    assert_eq!(
        bad_ttl.details.get("reason").and_then(Value::as_str),
        Some("out_of_range")
    );

    // Revoked session is not active.
    admin
        .admin_session_revoke(
            &RevokeSessionParams {
                session_id: other.session.session_id.clone(),
            },
            None,
        )
        .expect("revoke");
    let inactive = expect_api_error(admin.admin_upload_session_create(
        &CreateUploadSessionParams {
            session_id: Some(other.session.session_id.clone()),
            target_placement: None,
            ttl_seconds: None,
        },
        None,
    ));
    assert_eq!(inactive.code, ErrorCode::Conflict);
    assert_eq!(
        inactive.details.get("reason").and_then(Value::as_str),
        Some("session_not_active")
    );

    let created = admin
        .admin_upload_session_create(
            &CreateUploadSessionParams {
                session_id: Some(session.session.session_id.clone()),
                target_placement: Some(Placement {
                    path: "/incoming/hero".to_string(),
                }),
                ttl_seconds: Some(120),
            },
            Some("upload-create-1"),
        )
        .expect("create upload session");
    assert_eq!(created.status, UploadSessionStatus::Open);
    assert_eq!(created.target_placement.path, "/incoming/hero");
    assert!(created.files.is_empty());
    // Idempotent replay returns the same upload.
    let replay = admin
        .admin_upload_session_create(
            &CreateUploadSessionParams {
                session_id: Some(session.session.session_id.clone()),
                target_placement: Some(Placement {
                    path: "/incoming/hero".to_string(),
                }),
                ttl_seconds: Some(120),
            },
            Some("upload-create-1"),
        )
        .expect("create replay");
    assert_eq!(replay.upload_id, created.upload_id);

    let png = fs::read(workspace.samples_root.join(SampleCode::D.relative_path())).unwrap();
    let first_half = &png[..png.len() / 2];
    let second_half = &png[png.len() / 2..];
    let put1 = admin
        .admin_upload_session_put(
            &UploadPutParams {
                upload_id: created.upload_id.clone(),
                path: "nested/up.png".to_string(),
                offset: 0,
                data_base64: base64::engine::general_purpose::STANDARD.encode(first_half),
            },
            Some("put-key-1"),
        )
        .expect("put 1");
    assert_eq!(put1.size_bytes, first_half.len() as u64);
    assert_eq!(put1.received_offset, first_half.len() as u64);
    // Same idempotency key replays without appending twice.
    let put1_replay = admin
        .admin_upload_session_put(
            &UploadPutParams {
                upload_id: created.upload_id.clone(),
                path: "nested/up.png".to_string(),
                offset: 0,
                data_base64: base64::engine::general_purpose::STANDARD.encode(first_half),
            },
            Some("put-key-1"),
        )
        .expect("put replay");
    assert_eq!(put1_replay, put1);
    // Offset mismatch reports expected offset.
    let mismatch = expect_api_error(admin.admin_upload_session_put(
        &UploadPutParams {
            upload_id: created.upload_id.clone(),
            path: "nested/up.png".to_string(),
            offset: 0,
            data_base64: base64::engine::general_purpose::STANDARD.encode(second_half),
        },
        None,
    ));
    assert_eq!(mismatch.code, ErrorCode::Conflict);
    assert_eq!(
        mismatch.details.get("reason").and_then(Value::as_str),
        Some("upload_offset_mismatch")
    );
    assert_eq!(
        mismatch
            .details
            .get("expected_offset")
            .and_then(Value::as_u64),
        Some(first_half.len() as u64)
    );
    let put2 = admin
        .admin_upload_session_put(
            &UploadPutParams {
                upload_id: created.upload_id.clone(),
                path: "nested/up.png".to_string(),
                offset: first_half.len() as u64,
                data_base64: base64::engine::general_purpose::STANDARD.encode(second_half),
            },
            None,
        )
        .expect("put 2");
    assert_eq!(put2.size_bytes, png.len() as u64);

    for bad in [
        "../evil.png",
        "/abs.png",
        "a\\b.png",
        "a/../b.png",
        "a//b.png",
        "a:b.png",
    ] {
        let error = expect_api_error(admin.admin_upload_session_put(
            &UploadPutParams {
                upload_id: created.upload_id.clone(),
                path: bad.to_string(),
                offset: 0,
                data_base64: base64::engine::general_purpose::STANDARD.encode(b"x"),
            },
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "path {bad}");
        assert_eq!(
            error.details.get("reason").and_then(Value::as_str),
            Some("invalid_upload_path"),
            "path {bad}"
        );
    }
    // Empty chunk and oversized decoded chunk.
    let empty = expect_api_error(admin.admin_upload_session_put(
        &UploadPutParams {
            upload_id: created.upload_id.clone(),
            path: "empty.png".to_string(),
            offset: 0,
            data_base64: String::new(),
        },
        None,
    ));
    assert_eq!(empty.code, ErrorCode::InvalidRequest);

    let sealed = admin
        .admin_upload_session_seal(
            &UploadSealParams {
                upload_id: created.upload_id.clone(),
            },
            Some("seal-key-1"),
        )
        .expect("seal");
    assert_eq!(sealed.status, UploadSessionStatus::Sealed);
    assert!(sealed.sealed_at.is_some());
    assert_eq!(sealed.files.len(), 1);
    assert_eq!(sealed.files[0].path, "nested/up.png");
    assert_eq!(sealed.files[0].size_bytes, png.len() as u64);
    assert_eq!(
        sealed.files[0].sha256.as_deref(),
        Some(shiori_core::process::auth::sha256_hex(&png).as_str())
    );
    // Repeated seal is idempotent and audited only once.
    let sealed_again = admin
        .admin_upload_session_seal(
            &UploadSealParams {
                upload_id: created.upload_id.clone(),
            },
            None,
        )
        .expect("seal again");
    assert_eq!(sealed_again, sealed);
    let audit = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.upload_session.seal".to_string()),
            limit: Some(100),
            ..AuditReadParams::default()
        })
        .expect("audit read");
    assert_eq!(audit.events.len(), 1);
    let put_audit = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.upload_session.put".to_string()),
            limit: Some(100),
            ..AuditReadParams::default()
        })
        .expect("audit read put");
    assert!(put_audit.events.is_empty(), "put chunks are not audited");
    // Put after seal conflicts.
    let not_open = expect_api_error(admin.admin_upload_session_put(
        &UploadPutParams {
            upload_id: created.upload_id.clone(),
            path: "nested/up.png".to_string(),
            offset: png.len() as u64,
            data_base64: base64::engine::general_purpose::STANDARD.encode(b"x"),
        },
        None,
    ));
    assert_eq!(not_open.code, ErrorCode::Conflict);
    assert_eq!(
        not_open.details.get("reason").and_then(Value::as_str),
        Some("upload_not_open")
    );

    // List filters by session/status.
    let listed = admin
        .admin_upload_session_list(&ListUploadSessionsParams {
            session_id: Some(session.session.session_id.clone()),
            status: Some(UploadSessionStatus::Sealed),
        })
        .expect("list");
    assert_eq!(listed.sessions.len(), 1);
    assert_eq!(listed.sessions[0].upload_id, created.upload_id);

    // Cancel removes staging and keeps record; repeat is idempotent.
    let cancelled = admin
        .admin_upload_session_cancel(
            &UploadCancelParams {
                upload_id: created.upload_id.clone(),
            },
            Some("cancel-key-1"),
        )
        .expect("cancel");
    assert_eq!(cancelled.status, UploadSessionStatus::Cancelled);
    assert!(
        !workspace
            .library
            .join("tmp/uploads")
            .join(&created.upload_id)
            .exists()
    );
    let cancelled_again = admin
        .admin_upload_session_cancel(
            &UploadCancelParams {
                upload_id: created.upload_id.clone(),
            },
            None,
        )
        .expect("cancel again");
    assert_eq!(cancelled_again.status, UploadSessionStatus::Cancelled);
    let cancel_audit = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.upload_session.cancel".to_string()),
            limit: Some(100),
            ..AuditReadParams::default()
        })
        .expect("cancel audit");
    assert_eq!(cancel_audit.events.len(), 1);

    // Data sessions cannot call admin upload methods.
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");
    let denied =
        expect_api_error(data.admin_upload_session_list(&ListUploadSessionsParams::default()));
    assert_eq!(denied.code, ErrorCode::CapabilityRequired);

    proc.stop();
}

#[test]
fn upload_import_plan_commit_preview_options_and_placement() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let session = issue_session(&mut admin, "importer", CapabilityTier::FullContentWrite);
    let mut data =
        ApiClient::connect_data(&workspace.runtime, &session.token).expect("connect data");

    let upload = admin
        .admin_upload_session_create(
            &CreateUploadSessionParams {
                session_id: Some(session.session.session_id.clone()),
                target_placement: Some(Placement {
                    path: "/incoming/hero".to_string(),
                }),
                ttl_seconds: Some(3600),
            },
            None,
        )
        .expect("create upload");
    upload_file_from_path(
        &mut admin,
        &upload.upload_id,
        "idle.png",
        &workspace.samples_root.join(SampleCode::D.relative_path()),
    );
    upload_file_from_path(
        &mut admin,
        &upload.upload_id,
        "atlas.png",
        &workspace.samples_root.join(SampleCode::A.relative_path()),
    );
    // A non-PNG extra file for mixed-format item results.
    let note = b"not an image".to_vec();
    upload_chunked(&mut admin, &upload.upload_id, "notes.txt", &note);
    admin
        .admin_upload_session_seal(
            &UploadSealParams {
                upload_id: upload.upload_id.clone(),
            },
            None,
        )
        .expect("seal");

    // Session not bound to the upload cannot use it.
    let other = issue_session(&mut admin, "other", CapabilityTier::FullContentWrite);
    let mut other_data = ApiClient::connect_data(&workspace.runtime, &other.token).expect("other");
    let hidden = expect_api_error(other_data.assets_import_plan(
        &plan_params(
            None,
            Some(upload.upload_id.clone()),
            vec![manifest_item("idle.png", None, single_spec())],
            None,
        ),
        None,
    ));
    assert_eq!(hidden.code, ErrorCode::NotFound);

    // Placement outside upload target is a per-item out_of_scope.
    let plan = data
        .assets_import_plan(
            &plan_params(
                None,
                Some(upload.upload_id.clone()),
                vec![
                    ImportManifestItem {
                        source: "idle.png".to_string(),
                        files: None,
                        metadata: Some(samples::sample_metadata(SampleCode::D)),
                        placement: Some(Placement {
                            path: "/incoming/hero/idle".to_string(),
                        }),
                        frame_structure: Some(single_spec()),
                    },
                    ImportManifestItem {
                        source: "atlas.png".to_string(),
                        files: None,
                        metadata: Some(samples::sample_metadata(SampleCode::A)),
                        placement: Some(Placement {
                            path: "/elsewhere/atlas".to_string(),
                        }),
                        frame_structure: Some(samples::sample_frame_structure(SampleCode::A)),
                    },
                    ImportManifestItem {
                        source: "notes.txt".to_string(),
                        files: None,
                        metadata: None,
                        placement: None,
                        frame_structure: Some(single_spec()),
                    },
                ],
                Some(ImportPreviewOptions {
                    background: Some(PreviewBackground::Dark),
                    columns: Some(3),
                    render_previews: None,
                }),
            ),
            Some("upload-plan-1"),
        )
        .expect("plan upload");
    assert_eq!(plan.status, BatchStatus::Partial);
    assert_eq!(plan.success_count, 1);
    assert_eq!(plan.failure_count, 2);
    // Item 0 succeeds with default target placement and dark background.
    let item0 = &plan.items[0];
    assert!(item0.ok, "{item0:?}");
    let draft0 = item0.draft.as_ref().unwrap();
    assert_eq!(draft0.placement.path, "/incoming/hero/idle");
    let preview = &draft0.draft_previews[0];
    assert_eq!(preview.background, PreviewBackground::Dark);
    // Draft preview is readable from the bound session.
    let read = data
        .previews_read(&PreviewReadParams {
            preview_id: preview.preview_id.clone(),
            max_size: None,
        })
        .expect("read draft preview");
    assert_eq!(read.preview.background, PreviewBackground::Dark);
    // Item 1 is outside target namespace.
    assert_eq!(
        plan.items[1]
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("placement_outside_target")
    );
    assert_eq!(
        plan.items[2].error.as_ref().unwrap().code,
        ErrorCode::InvalidRequest
    );
    assert_eq!(
        plan.items[2]
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("frame_structure_not_applicable")
    );
    let last_item = &plan.items[0];

    // Root-draft preview options columns apply to slot_overlay.
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let root_plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id.clone()),
                None,
                vec![manifest_item(
                    SampleCode::A.relative_path(),
                    Some(Placement {
                        path: "/library/hero".to_string(),
                    }),
                    samples::sample_frame_structure(SampleCode::A),
                )],
                Some(ImportPreviewOptions {
                    background: Some(PreviewBackground::Light),
                    columns: Some(2),
                    render_previews: None,
                }),
            ),
            None,
        )
        .expect("root plan");
    assert_eq!(root_plan.status, BatchStatus::Succeeded);
    let root_draft = root_plan.items[0].draft.as_ref().unwrap();
    assert_eq!(root_draft.placement.path, "/library/hero");
    let overlay = root_draft
        .draft_previews
        .iter()
        .find(|preview| preview.kind == PreviewKind::SlotOverlay)
        .expect("slot overlay");
    assert_eq!(overlay.background, PreviewBackground::Light);
    assert_eq!(overlay.frames.len(), 8);
    // 2 columns, 4 rows: compute expected height from layout.
    let read_overlay = admin
        .previews_read(&PreviewReadParams {
            preview_id: overlay.preview_id.clone(),
            max_size: None,
        })
        .expect("read overlay");
    assert_eq!(read_overlay.preview.background, PreviewBackground::Light);

    // Invalid preview options columns.
    let bad_columns = expect_api_error(admin.assets_import_plan(
        &plan_params(
            Some(root_id.clone()),
            None,
            vec![manifest_item(
                SampleCode::D.relative_path(),
                None,
                single_spec(),
            )],
            Some(ImportPreviewOptions {
                background: None,
                columns: Some(17),
                render_previews: None,
            }),
        ),
        None,
    ));
    assert_eq!(bad_columns.code, ErrorCode::InvalidRequest);

    // Commit the upload draft with retry; precheck failures stay in the job
    // result at their original manifest indices alongside the imported item.
    let commit = data
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id.clone(),
            },
            Some("upload-commit-1"),
        )
        .expect("commit upload draft");
    let replay = data
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id.clone(),
            },
            Some("upload-commit-1"),
        )
        .expect("commit replay");
    assert_eq!(replay.job_id, commit.job_id);
    let job = wait_job(&mut admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Partial, "job: {job:?}");
    assert_eq!(job.progress.completed, 3);
    assert_eq!(job.progress.total, 3);
    let result = match job.result.unwrap() {
        JobResult::ImportCommit(result) => result,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(result.success_count, 1);
    assert_eq!(result.failure_count, 2);
    assert_eq!(result.items.len(), 3);
    assert_eq!(
        result
            .items
            .iter()
            .map(|item| item.index)
            .collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
    assert!(result.items[0].ok);
    assert!(!result.items[1].ok);
    assert_eq!(
        result.items[1]
            .error
            .as_ref()
            .and_then(|error| error.details.get("reason"))
            .and_then(Value::as_str),
        Some("placement_outside_target")
    );
    assert!(!result.items[2].ok);
    assert_eq!(
        result.items[2].error.as_ref().map(|error| error.code),
        Some(ErrorCode::InvalidRequest)
    );
    let asset_id = result.items[0].asset_id.clone().unwrap();
    let asset = get_asset(&mut admin, &asset_id);
    assert_eq!(asset.placement.path, "/incoming/hero/idle");
    assert_eq!(asset.asset_class, AssetClass::StaticImage);

    // Upload cannot be reused after commit (consumed or cleaned up).
    let upload_row_status: Option<String> = {
        let db = open_db(&workspace.library);
        db.query_row(
            "SELECT status FROM upload_sessions WHERE upload_id = ?1",
            rusqlite::params![upload.upload_id],
            |row| row.get(0),
        )
        .ok()
    };
    if let Some(status) = upload_row_status {
        assert_eq!(status, "consumed");
    }
    let reuse = expect_api_error(data.assets_import_plan(
        &plan_params(
            None,
            Some(upload.upload_id.clone()),
            vec![manifest_item("idle.png", None, single_spec())],
            None,
        ),
        None,
    ));
    assert!(
        reuse.code == ErrorCode::Conflict || reuse.code == ErrorCode::NotFound,
        "{reuse:?}"
    );
    wait_until("consumed upload staging cleanup", || {
        !workspace
            .library
            .join("tmp/uploads")
            .join(&upload.upload_id)
            .exists()
    });
    // Active placement conflict on plan.
    let conflict_plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id.clone()),
                None,
                vec![manifest_item(
                    SampleCode::D.relative_path(),
                    Some(Placement {
                        path: "/incoming/hero/idle".to_string(),
                    }),
                    single_spec(),
                )],
                None,
            ),
            None,
        )
        .expect("conflict plan");
    assert_eq!(conflict_plan.status, BatchStatus::Failed);
    let conflict_error = conflict_plan.items[0].error.as_ref().unwrap();
    assert_eq!(conflict_error.code, ErrorCode::Conflict);
    assert_eq!(
        conflict_error.details.get("reason").and_then(Value::as_str),
        Some("placement_conflict")
    );
    assert_eq!(
        conflict_error
            .details
            .get("current_asset_id")
            .and_then(Value::as_str),
        Some(asset_id.as_str())
    );
    let _ = last_item;

    proc.stop();
}

#[test]
fn upload_expiry_cleanup_and_cancel_staging() {
    let workspace = make_workspace();
    let start_env = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-01-01T00:00:00Z"),
    ];
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &start_env,
    );
    let session = issue_session(&mut admin, "clock-user", CapabilityTier::FullContentWrite);
    let created = admin
        .admin_upload_session_create(
            &CreateUploadSessionParams {
                session_id: Some(session.session.session_id.clone()),
                target_placement: None,
                ttl_seconds: Some(60),
            },
            None,
        )
        .expect("create");
    upload_file_from_path(
        &mut admin,
        &created.upload_id,
        "d.png",
        &workspace.samples_root.join(SampleCode::D.relative_path()),
    );
    let staging = workspace
        .library
        .join("tmp/uploads")
        .join(&created.upload_id);
    assert!(staging.join("d.png").exists());
    proc.stop();

    let next_env = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-01-01T00:01:01Z"),
    ];
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &next_env,
    );
    // List hides expired sessions even before cleanup.
    let listed = admin
        .admin_upload_session_list(&ListUploadSessionsParams::default())
        .expect("list");
    assert!(
        listed
            .sessions
            .iter()
            .all(|session| session.upload_id != created.upload_id)
    );
    // An orphan upload directory from an interrupted session is cleaned by GC.
    let orphan = workspace.library.join("tmp/uploads/orphan-session");
    fs::create_dir_all(&orphan).unwrap();
    fs::write(orphan.join("leftover.bin"), b"x").unwrap();
    admin
        .admin_maintenance_gc(&GcParams::default(), None)
        .expect("gc");
    assert!(
        !staging.exists(),
        "expired staging directory must be removed"
    );
    assert!(!orphan.exists(), "orphan upload directory must be removed");
    let row_count: i64 = {
        let db = open_db(&workspace.library);
        db.query_row(
            "SELECT COUNT(*) FROM upload_sessions WHERE upload_id = ?1",
            rusqlite::params![created.upload_id],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert_eq!(row_count, 0);
    proc.stop();
}

#[test]
fn admin_owned_upload_session_detect_plan_commit_and_data_denial() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let session = issue_session(
        &mut admin,
        "data-uploader",
        CapabilityTier::FullContentWrite,
    );
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");

    let empty = expect_api_error(admin.admin_upload_session_create(
        &CreateUploadSessionParams {
            session_id: Some(String::new()),
            target_placement: None,
            ttl_seconds: None,
        },
        None,
    ));
    assert_eq!(empty.code, ErrorCode::InvalidRequest);
    assert_eq!(
        empty.details.get("reason").and_then(Value::as_str),
        Some("invalid_value")
    );

    let upload = admin
        .admin_upload_session_create(
            &CreateUploadSessionParams {
                session_id: None,
                target_placement: Some(Placement {
                    path: "/desktop/import".to_string(),
                }),
                ttl_seconds: None,
            },
            Some("admin-upload-create-1"),
        )
        .expect("create admin-owned upload");
    assert_eq!(upload.session_id, None);
    assert_eq!(upload.status, UploadSessionStatus::Open);
    let created_json = serde_json::to_value(&upload).expect("encode upload");
    assert!(created_json.get("session_id").is_none());
    upload_file_from_path(
        &mut admin,
        &upload.upload_id,
        "hero/idle.png",
        &workspace.samples_root.join(SampleCode::D.relative_path()),
    );
    let sealed = admin
        .admin_upload_session_seal(
            &UploadSealParams {
                upload_id: upload.upload_id.clone(),
            },
            None,
        )
        .expect("seal");
    assert_eq!(sealed.session_id, None);
    assert_eq!(sealed.status, UploadSessionStatus::Sealed);

    let all = admin
        .admin_upload_session_list(&ListUploadSessionsParams::default())
        .expect("list all uploads");
    let listed = all
        .sessions
        .iter()
        .find(|entry| entry.upload_id == upload.upload_id)
        .expect("admin-owned upload listed");
    assert_eq!(listed.session_id, None);
    let filtered = admin
        .admin_upload_session_list(&ListUploadSessionsParams {
            session_id: Some(session.session.session_id.clone()),
            status: None,
        })
        .expect("filtered upload list");
    assert!(
        filtered
            .sessions
            .iter()
            .all(|entry| entry.upload_id != upload.upload_id)
    );

    // Data sessions cannot use admin-owned uploads as a controlled source.
    let denied_detect = expect_api_error(data.assets_frame_structure_detect(
        &DetectFrameStructureParams {
            root_id: None,
            upload_id: Some(upload.upload_id.clone()),
            source: "hero/idle.png".to_string(),
        },
    ));
    assert_eq!(denied_detect.code, ErrorCode::NotFound);
    let denied_plan = expect_api_error(data.assets_import_plan(
        &plan_params(
            None,
            Some(upload.upload_id.clone()),
            vec![manifest_item("hero/idle.png", None, single_spec())],
            None,
        ),
        None,
    ));
    assert_eq!(denied_plan.code, ErrorCode::NotFound);

    let detected = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: None,
            upload_id: Some(upload.upload_id.clone()),
            source: "hero/idle.png".to_string(),
        })
        .expect("admin detect admin-owned upload");
    assert_eq!(detected.source, "hero/idle.png");
    assert!(!detected.candidates.is_empty());

    let plan = admin
        .assets_import_plan(
            &plan_params(
                None,
                Some(upload.upload_id.clone()),
                vec![ImportManifestItem {
                    source: "hero/idle.png".to_string(),
                    files: None,
                    metadata: Some(samples::sample_metadata(SampleCode::D)),
                    placement: None,
                    frame_structure: Some(single_spec()),
                }],
                None,
            ),
            None,
        )
        .expect("admin plan admin-owned upload");
    assert_eq!(plan.status, BatchStatus::Succeeded, "{plan:?}");
    let draft = plan.items[0].draft.as_ref().expect("draft");
    assert_eq!(draft.placement.path, "/desktop/import");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id.clone(),
            },
            None,
        )
        .expect("commit admin-owned upload");
    let job = wait_job(&mut admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let result = match job.result.unwrap() {
        JobResult::ImportCommit(result) => result,
        other => panic!("unexpected job result {other:?}"),
    };
    let asset_id = result.items[0].asset_id.clone().expect("asset id");
    let version_id = result.items[0].version_id.clone().expect("version id");
    let asset = get_asset(&mut admin, &asset_id);
    assert_eq!(asset.placement.path, "/desktop/import");
    let upload_status: Option<String> = {
        let db = open_db(&workspace.library);
        db.query_row(
            "SELECT status FROM upload_sessions WHERE upload_id = ?1",
            rusqlite::params![upload.upload_id],
            |row| row.get(0),
        )
        .ok()
    };
    if let Some(status) = upload_status {
        assert_eq!(status, "consumed");
    }

    // Admin replace_content can use admin-owned uploads; data sessions cannot.
    let replacement = admin
        .admin_upload_session_create(
            &CreateUploadSessionParams {
                session_id: None,
                target_placement: None,
                ttl_seconds: None,
            },
            None,
        )
        .expect("replacement upload");
    upload_file_from_path(
        &mut admin,
        &replacement.upload_id,
        "replacement.png",
        &workspace.samples_root.join(SampleCode::D.relative_path()),
    );
    admin
        .admin_upload_session_seal(
            &UploadSealParams {
                upload_id: replacement.upload_id.clone(),
            },
            None,
        )
        .expect("seal replacement");
    let denied_replace = expect_api_error(data.assets_replace_content(
        &ReplaceContentParams {
            asset_id: asset_id.clone(),
            expected_version: version_id.clone(),
            root_id: None,
            upload_id: Some(replacement.upload_id.clone()),
            source: "replacement.png".to_string(),
            files: None,
            frame_structure: Some(single_spec()),
            reuse_frame_structure: None,
            dry_run: Some(true),
        },
        None,
    ));
    assert_eq!(denied_replace.code, ErrorCode::NotFound);
    let admin_dry = admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id,
                expected_version: version_id,
                root_id: None,
                upload_id: Some(replacement.upload_id.clone()),
                source: "replacement.png".to_string(),
                files: None,
                frame_structure: Some(single_spec()),
                reuse_frame_structure: None,
                dry_run: Some(true),
            },
            None,
        )
        .expect("admin replace dry run with admin-owned upload");
    assert!(admin_dry.dry_run);
    assert!(!admin_dry.applied);
    admin
        .admin_upload_session_cancel(
            &UploadCancelParams {
                upload_id: replacement.upload_id,
            },
            None,
        )
        .expect("cancel replacement upload");
    proc.stop();
}

#[test]
fn trash_list_orders_paginates_filters_and_requires_admin() {
    let workspace = make_workspace();
    let env_t1 = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-01-01T00:00:00Z"),
    ];
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &env_t1,
    );
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let active = import_static_at(&mut admin, &root_id, "Trash active", "/trash/active");
    let first = import_static_at(&mut admin, &root_id, "Trash B", "/trash/b");
    let second = import_static_at(&mut admin, &root_id, "Trash C", "/trash/c");
    let purged = import_static_at(&mut admin, &root_id, "Trash purged", "/trash/purged");
    let late = import_static_at(&mut admin, &root_id, "Trash late", "/trash/late");
    let trash = admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![
                    LifecycleItemRequest {
                        asset_id: first.asset_id.clone(),
                        expected_version: None,
                        placement: None,
                    },
                    LifecycleItemRequest {
                        asset_id: second.asset_id.clone(),
                        expected_version: None,
                        placement: None,
                    },
                    LifecycleItemRequest {
                        asset_id: purged.asset_id.clone(),
                        expected_version: None,
                        placement: None,
                    },
                ],
            },
            None,
        )
        .expect("trash at t1");
    assert_eq!(trash.success_count, 3, "{trash:?}");
    let purge = admin
        .admin_retention_purge(
            &PurgeRetentionParams {
                dry_run: None,
                items: vec![PurgeRetentionItem {
                    asset_id: purged.asset_id.clone(),
                    expected_version: None,
                }],
            },
            None,
        )
        .expect("purge");
    assert_eq!(purge.success_count, 1);
    proc.stop();

    let env_t2 = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-01-01T01:00:00Z"),
    ];
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &env_t2,
    );
    let trash_late = admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: late.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash at t2");
    assert_eq!(trash_late.items[0].status, LifecycleItemStatus::Trashed);

    let mut expected = [
        (
            first.asset_id.clone(),
            first.version_id.clone(),
            "Trash B".to_string(),
            "2026-01-01T00:00:00Z".to_string(),
            "2026-01-08T00:00:00Z".to_string(),
            "/trash/b".to_string(),
        ),
        (
            second.asset_id.clone(),
            second.version_id.clone(),
            "Trash C".to_string(),
            "2026-01-01T00:00:00Z".to_string(),
            "2026-01-08T00:00:00Z".to_string(),
            "/trash/c".to_string(),
        ),
        (
            late.asset_id.clone(),
            late.version_id.clone(),
            "Trash late".to_string(),
            "2026-01-01T01:00:00Z".to_string(),
            "2026-01-08T01:00:00Z".to_string(),
            "/trash/late".to_string(),
        ),
    ];
    expected.sort_by(|a, b| a.4.cmp(&b.4).then_with(|| a.0.cmp(&b.0)));
    let event_seq_before = admin.server_info().expect("info").event_seq;
    let listed = admin
        .admin_trash_list(&TrashListParams::default())
        .expect("trash list");
    assert_eq!(listed.total, 3);
    assert_eq!(listed.items.len(), 3);
    assert!(!listed.has_more);
    assert!(listed.next_cursor.is_none());
    for (item, (asset_id, version_id, title, trashed_at, purge_after, placement)) in
        listed.items.iter().zip(expected.iter())
    {
        assert_eq!(&item.asset_id, asset_id);
        assert_eq!(&item.version_id, version_id);
        assert_eq!(item.asset_class, AssetClass::StaticImage);
        assert_eq!(item.title.as_deref(), Some(title.as_str()));
        assert_eq!(&item.trashed_at, trashed_at);
        assert_eq!(&item.purge_after, purge_after);
        assert_eq!(&item.placement.path, placement);
    }
    assert!(
        listed
            .items
            .iter()
            .all(|item| item.asset_id != active.asset_id && item.asset_id != purged.asset_id)
    );
    assert_eq!(
        admin.server_info().expect("info").event_seq,
        event_seq_before
    );

    let page1 = admin
        .admin_trash_list(&TrashListParams {
            limit: Some(2),
            cursor: None,
        })
        .expect("page 1");
    assert_eq!(page1.total, 3);
    assert_eq!(page1.items, listed.items[..2].to_vec());
    assert!(page1.has_more);
    let cursor = page1.next_cursor.clone().expect("next cursor");
    let page2 = admin
        .admin_trash_list(&TrashListParams {
            limit: Some(2),
            cursor: Some(cursor.clone()),
        })
        .expect("page 2");
    assert_eq!(page2.total, 3);
    assert_eq!(page2.items, listed.items[2..].to_vec());
    assert!(!page2.has_more);
    assert!(page2.next_cursor.is_none());

    let wrong_limit = expect_api_error(admin.admin_trash_list(&TrashListParams {
        limit: Some(1),
        cursor: Some(cursor.clone()),
    }));
    assert_eq!(wrong_limit.code, ErrorCode::InvalidRequest);
    assert_eq!(
        wrong_limit.details.get("field").and_then(Value::as_str),
        Some("cursor")
    );
    assert_eq!(
        wrong_limit.details.get("reason").and_then(Value::as_str),
        Some("invalid_cursor")
    );
    let invalid_cursor = expect_api_error(admin.admin_trash_list(&TrashListParams {
        limit: None,
        cursor: Some("invalid".to_string()),
    }));
    assert_eq!(invalid_cursor.code, ErrorCode::InvalidRequest);
    assert_eq!(
        invalid_cursor.details.get("reason").and_then(Value::as_str),
        Some("invalid_cursor")
    );
    let bad_cursor_type =
        expect_api_error(admin.call_value("admin.trash.list", json!({ "cursor": 3 }), None));
    assert_eq!(bad_cursor_type.code, ErrorCode::InvalidRequest);
    assert_eq!(
        bad_cursor_type
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("invalid_type")
    );
    for limit in [0u32, 101] {
        let error = expect_api_error(admin.admin_trash_list(&TrashListParams {
            limit: Some(limit),
            cursor: None,
        }));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(
            error.details.get("field").and_then(Value::as_str),
            Some("limit")
        );
        assert_eq!(
            error.details.get("reason").and_then(Value::as_str),
            Some("out_of_range")
        );
    }

    let session = issue_session(&mut admin, "trash-data", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");
    let denied = expect_api_error(data.admin_trash_list(&TrashListParams::default()));
    assert_eq!(denied.code, ErrorCode::CapabilityRequired);
    assert_eq!(
        denied
            .details
            .get("required_channel")
            .and_then(Value::as_str),
        Some("admin")
    );
    proc.stop();
}

#[test]
fn data_session_last_used_at_updates_throttles_and_ignores_admin_calls() {
    let workspace = make_workspace();
    let env_t1 = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-01-01T00:00:00Z"),
    ];
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &env_t1,
    );
    let session = issue_session(&mut admin, "activity", CapabilityTier::ReadOnly);
    let session_id = session.session.session_id.clone();
    let last_used = |admin: &mut ApiClient, session_id: &str| -> Option<String> {
        admin
            .admin_session_list(&SessionListParams::default())
            .expect("session list")
            .sessions
            .into_iter()
            .find(|entry| entry.session_id == session_id)
            .expect("session present")
            .last_used_at
    };
    assert_eq!(last_used(&mut admin, &session_id), None);

    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");
    data.server_info().expect("data read");
    assert_eq!(
        last_used(&mut admin, &session_id).as_deref(),
        Some("2026-01-01T00:00:00Z")
    );
    let who = data.session_info().expect("session info");
    assert_eq!(
        who.session.expect("session").last_used_at.as_deref(),
        Some("2026-01-01T00:00:00Z")
    );
    admin.admin_server_info().expect("admin info");
    assert_eq!(
        last_used(&mut admin, &session_id).as_deref(),
        Some("2026-01-01T00:00:00Z")
    );
    proc.stop();

    let env_t2 = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-01-01T00:00:30Z"),
    ];
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &env_t2,
    );
    admin.admin_server_info().expect("admin info t2");
    assert_eq!(
        last_used(&mut admin, &session_id).as_deref(),
        Some("2026-01-01T00:00:00Z")
    );
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data t2");
    data.server_info().expect("data read t2");
    assert_eq!(
        last_used(&mut admin, &session_id).as_deref(),
        Some("2026-01-01T00:00:00Z")
    );
    proc.stop();

    let env_t3 = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-01-01T00:02:00Z"),
    ];
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &env_t3,
    );
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data t3");
    data.server_info().expect("data read t3");
    assert_eq!(
        last_used(&mut admin, &session_id).as_deref(),
        Some("2026-01-01T00:02:00Z")
    );
    proc.stop();
}

#[test]
fn import_commit_rechecks_placement_conflicts_between_batch_items() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let placement = Placement {
        path: "/shared/duplicate".to_string(),
    };
    let plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id),
                None,
                vec![
                    manifest_item(
                        SampleCode::D.relative_path(),
                        Some(placement.clone()),
                        single_spec(),
                    ),
                    manifest_item(
                        SampleCode::D.relative_path(),
                        Some(placement),
                        single_spec(),
                    ),
                ],
                None,
            ),
            None,
        )
        .expect("plan");
    assert_eq!(plan.status, BatchStatus::Succeeded, "{plan:?}");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit");
    let job = wait_job(&mut admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Partial, "{job:?}");
    let result = match job.result.expect("result") {
        JobResult::ImportCommit(result) => result,
        other => panic!("unexpected job result: {other:?}"),
    };
    assert_eq!(result.success_count, 1);
    assert_eq!(result.failure_count, 1);
    assert!(result.items[0].ok);
    let first_asset = result.items[0].asset_id.clone().expect("first asset");
    let second_error = result.items[1].error.as_ref().expect("second error");
    assert_eq!(second_error.code, ErrorCode::Conflict);
    assert_eq!(
        second_error.details.get("reason").and_then(Value::as_str),
        Some("placement_conflict")
    );
    assert_eq!(
        second_error
            .details
            .get("current_asset_id")
            .and_then(Value::as_str),
        Some(first_asset.as_str())
    );
    assert_eq!(
        get_asset(&mut admin, &first_asset).placement.path,
        "/shared/duplicate"
    );
    proc.stop();
}

// ---------------------------------------------------------------------------
// Detection tests
// ---------------------------------------------------------------------------

fn detect_candidate_grid(candidate: &DetectFrameStructureCandidate) -> GridSpec {
    candidate
        .frame_structure
        .grid
        .clone()
        .expect("grid candidate")
}

#[test]
fn detect_sample_a_alpha_grid_and_single_fallback() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let result = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id.clone()),
            upload_id: None,
            source: SampleCode::A.relative_path().to_string(),
        })
        .expect("detect");
    assert_eq!(result.source, SampleCode::A.relative_path());
    assert_eq!(result.source_width, 256);
    assert_eq!(result.source_height, 128);
    assert_eq!(
        result.source_sha256,
        "04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d"
    );
    assert!(result.candidates.len() >= 2);
    let last = result.candidates.last().unwrap();
    assert_eq!(last.candidate_id, "single");
    assert_eq!(last.source_kind, FrameStructureCandidateSource::Single);
    assert_eq!(last.confidence, 0.1);
    let detected: Vec<_> = result
        .candidates
        .iter()
        .filter(|candidate| candidate.source_kind == FrameStructureCandidateSource::Detected)
        .collect();
    assert!(
        !detected.is_empty(),
        "expected detected candidates, got {:?}",
        result.candidates
    );
    let first = detected[0];
    assert_eq!(first.candidate_id, "detected-1");
    let grid = detect_candidate_grid(first);
    assert_eq!(grid.columns, 4);
    assert_eq!(grid.rows, 2);
    assert_eq!(grid.cell, [64, 64]);
    assert_eq!(grid.gap, [0, 0]);
    assert_eq!(grid.origin, [0, 0]);
    assert_eq!(
        first.frame_structure.empty_keys.as_deref(),
        Some(&["f07".to_string()][..])
    );
    let sequence = &first.frame_structure.sequences.as_ref().unwrap()[0];
    assert_eq!(sequence.frames.len(), 7);
    assert_eq!(sequence.fps, Some(12.0));
    assert!(!sequence.loop_play);
    assert!(
        first
            .warnings
            .iter()
            .any(|warning| warning.code == "timing_assumed")
    );
    assert_eq!(first.frame_structure_summary.slot_count, 8);
    assert_eq!(first.frame_structure_summary.empty_slot_count, 1);

    // Fully opaque sample D has no transparent content: only single fallback.
    let d = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id),
            upload_id: None,
            source: SampleCode::D.relative_path().to_string(),
        })
        .expect("detect D");
    assert_eq!(d.candidates.len(), 1);
    assert_eq!(
        d.candidates[0].source_kind,
        FrameStructureCandidateSource::Single
    );
    proc.stop();
}

#[test]
fn detect_atlas_description_and_synthetic_grids() {
    let workspace = make_workspace();
    // Synthetic 2x2 grid with transparent gaps and different cell content.
    let mut rgba = empty_rgba(72, 72);
    for row in 0..2u32 {
        for column in 0..2u32 {
            let x = 4 + column * 36;
            let y = 4 + row * 36;
            fill_rect(&mut rgba, 72, x, y, 28, 28, [240, 10, 10, 255]);
            // Distinct transparent notch per cell keeps patterns periodic but not identical.
            fill_rect(&mut rgba, 72, x + 2 + column * 3, y + 2, 6, 6, [0, 0, 0, 0]);
            if row == 1 {
                fill_rect(&mut rgba, 72, x + 16, y + 16, 10, 10, [0, 0, 0, 0]);
            }
        }
    }
    write_png(&workspace.samples_root, "synthetic/grid.png", 72, 72, &rgba);
    // Atlas description sibling for sample D path: create a custom atlas PNG + json.
    let atlas_png = encode_png(64, 32, &{
        let mut pixels = empty_rgba(64, 32);
        fill_rect(&mut pixels, 64, 0, 0, 30, 30, [255, 255, 255, 255]);
        fill_rect(&mut pixels, 64, 34, 0, 30, 30, [200, 200, 200, 255]);
        pixels
    });
    fs::create_dir_all(workspace.samples_root.join("atlas")).unwrap();
    fs::write(workspace.samples_root.join("atlas/desc.png"), &atlas_png).unwrap();
    let atlas_json = json!({
        "frames": [
            {
                "filename": "a",
                "frame": { "x": 0, "y": 0, "w": 30, "h": 30 },
                "rotated": false,
                "trimmed": false,
                "duration": 100
            },
            {
                "filename": "b",
                "frame": { "x": 34, "y": 0, "w": 30, "h": 30 },
                "rotated": false,
                "trimmed": false,
                "duration": 150
            }
        ],
        "meta": {
            "frameTags": [
                { "name": "default", "from": 0, "to": 1, "direction": "forward" }
            ],
            "size": { "w": 64, "h": 32 }
        }
    });
    fs::write(
        workspace.samples_root.join("atlas/desc.json"),
        serde_json::to_vec(&atlas_json).unwrap(),
    )
    .unwrap();
    // Malformed atlas description must be ignored.
    fs::write(
        workspace.samples_root.join("atlas/broken.json"),
        b"{not json",
    )
    .unwrap();
    let broken_png = encode_png(32, 16, &{
        let mut pixels = empty_rgba(32, 16);
        fill_rect(&mut pixels, 32, 0, 0, 10, 10, [1, 2, 3, 255]);
        pixels
    });
    fs::write(workspace.samples_root.join("atlas/broken.png"), &broken_png).unwrap();

    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);

    let desc = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id.clone()),
            upload_id: None,
            source: "atlas/desc.png".to_string(),
        })
        .expect("detect desc");
    assert_eq!(desc.candidates[0].candidate_id, "description");
    assert_eq!(
        desc.candidates[0].source_kind,
        FrameStructureCandidateSource::AtlasDescription
    );
    assert_eq!(desc.candidates[0].confidence, 0.95);
    let explicit_frames = desc.candidates[0].frame_structure.frames.as_ref().unwrap();
    assert_eq!(explicit_frames.len(), 2);
    assert_eq!(explicit_frames[0].key, "f00");
    let sequences = desc.candidates[0]
        .frame_structure
        .sequences
        .as_ref()
        .unwrap();
    assert_eq!(sequences[0].name, "default");
    assert_eq!(sequences[0].frames, vec!["f00", "f01"]);
    assert_eq!(sequences[0].frame_durations_ms, Some(vec![100, 150]));
    assert_eq!(sequences[0].fps, None);

    let broken = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id.clone()),
            upload_id: None,
            source: "atlas/broken.png".to_string(),
        })
        .expect("detect broken");
    assert!(
        broken
            .candidates
            .iter()
            .all(|candidate| candidate.source_kind
                != FrameStructureCandidateSource::AtlasDescription)
    );

    let grid = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id),
            upload_id: None,
            source: "synthetic/grid.png".to_string(),
        })
        .expect("detect synthetic");
    let detected = grid
        .candidates
        .iter()
        .find(|candidate| candidate.source_kind == FrameStructureCandidateSource::Detected)
        .expect("detected synthetic grid");
    let spec = detect_candidate_grid(detected);
    assert_eq!(spec.columns, 2);
    assert_eq!(spec.rows, 2);
    assert_eq!(spec.origin, [0, 0]);
    assert_eq!(spec.cell, [36, 36]);
    assert_eq!(spec.gap, [0, 0]);
    assert!(
        detected
            .warnings
            .iter()
            .any(|warning| warning.code == "timing_assumed")
    );
    proc.stop();
}

#[test]
fn detect_opaque_luminance_grid_without_offsets() {
    let workspace = make_workspace();
    // Opaque black-background sheet: regular 3x2 full-image grid, sprites
    // centered with transparent-like black margins and slightly varied shapes.
    let mut pixels = empty_rgba(180, 120);
    for y in 0..120u32 {
        for x in 0..180u32 {
            let index = ((y * 180 + x) * 4) as usize;
            pixels[index..index + 4].copy_from_slice(&[0, 0, 0, 255]);
        }
    }
    for row in 0..2u32 {
        for column in 0..3u32 {
            let x = column * 60 + 12;
            let y = row * 60 + 12;
            fill_rect(
                &mut pixels,
                180,
                x,
                y,
                36,
                36,
                [220, 80 + row as u8 * 30, 40 + column as u8 * 20, 255],
            );
            // Small cutout varies per frame while keeping the sheet periodic.
            fill_rect(
                &mut pixels,
                180,
                x + 8 + column * 4,
                y + 8 + row * 5,
                6,
                6,
                [0, 0, 0, 255],
            );
        }
    }
    write_png(
        &workspace.samples_root,
        "syn/opaque-grid.png",
        180,
        120,
        &pixels,
    );
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let result = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id),
            upload_id: None,
            source: "syn/opaque-grid.png".to_string(),
        })
        .expect("detect opaque grid");
    let first = result
        .candidates
        .iter()
        .find(|candidate| candidate.source_kind == FrameStructureCandidateSource::Detected)
        .expect("detected opaque grid");
    assert_eq!(first.label, "luminance projection 3x2");
    let grid = detect_candidate_grid(first);
    assert_eq!((grid.columns, grid.rows), (3, 2));
    assert_eq!(grid.origin, [0, 0]);
    assert_eq!(grid.cell, [60, 60]);
    assert_eq!(grid.gap, [0, 0]);
    assert_eq!(first.frame_structure_summary.slot_count, 6);
    proc.stop();
}

// ---------------------------------------------------------------------------
// Replace-content extensions
// ---------------------------------------------------------------------------

#[test]
fn replace_content_upload_and_reuse_frame_structure() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let session = issue_session(&mut admin, "replacer", CapabilityTier::FullContentWrite);
    let mut data =
        ApiClient::connect_data(&workspace.runtime, &session.token).expect("connect data");

    // Import sample A as a grid frame sequence.
    let plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id.clone()),
                None,
                vec![manifest_item(
                    SampleCode::A.relative_path(),
                    None,
                    samples::sample_frame_structure(SampleCode::A),
                )],
                None,
            ),
            None,
        )
        .expect("plan A");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit A");
    let job = wait_job(&mut admin, &commit.job_id);
    let result = match job.result.unwrap() {
        JobResult::ImportCommit(result) => result,
        other => panic!("{other:?}"),
    };
    let asset_id = result.items[0].asset_id.clone().unwrap();
    let v1 = result.items[0].version_id.clone().unwrap();
    let asset_v1 = get_asset(&mut admin, &asset_id);

    // Upload a replacement image (same dimensions as sample A) and test dry_run
    // without consuming the upload.
    let upload = admin
        .admin_upload_session_create(
            &CreateUploadSessionParams {
                session_id: Some(session.session.session_id.clone()),
                target_placement: None,
                ttl_seconds: None,
            },
            None,
        )
        .expect("create upload");
    let replacement_png = encode_png(256, 128, &samples::atlas_rgba());
    upload_chunked(
        &mut admin,
        &upload.upload_id,
        "replacement.png",
        &replacement_png,
    );
    admin
        .admin_upload_session_seal(
            &UploadSealParams {
                upload_id: upload.upload_id.clone(),
            },
            None,
        )
        .expect("seal");

    let dry = data
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset_id.clone(),
                expected_version: v1.clone(),
                root_id: None,
                upload_id: Some(upload.upload_id.clone()),
                source: "replacement.png".to_string(),
                files: None,
                frame_structure: None,
                reuse_frame_structure: Some(true),
                dry_run: Some(true),
            },
            None,
        )
        .expect("replace dry run");
    assert!(dry.dry_run);
    assert!(!dry.applied);
    assert_eq!(dry.current_version_id, v1);
    let plan_version = dry.plan.as_ref().unwrap();
    assert_eq!(plan_version.asset_class, AssetClass::FrameSequence);
    assert_eq!(plan_version.frame_map.mode, FrameStructureMode::Grid);
    assert_eq!(plan_version.sequences.len(), 1);
    assert_eq!(plan_version.frame_structure_summary.slot_count, 8);
    // Dry run does not consume the upload.
    let listed = admin
        .admin_upload_session_list(&ListUploadSessionsParams::default())
        .expect("list");
    assert_eq!(
        listed
            .sessions
            .iter()
            .find(|session| session.upload_id == upload.upload_id)
            .unwrap()
            .status,
        UploadSessionStatus::Sealed
    );

    // Conflicting options are rejected.
    let conflict = expect_api_error(data.assets_replace_content(
        &ReplaceContentParams {
            asset_id: asset_id.clone(),
            expected_version: v1.clone(),
            root_id: None,
            upload_id: Some(upload.upload_id.clone()),
            source: "replacement.png".to_string(),
            files: None,
            frame_structure: Some(single_spec()),
            reuse_frame_structure: Some(true),
            dry_run: Some(true),
        },
        None,
    ));
    assert_eq!(conflict.code, ErrorCode::InvalidRequest);
    assert_eq!(
        conflict.details.get("reason").and_then(Value::as_str),
        Some("conflicting_frame_structure_options")
    );

    // Formal replace with upload: creates a new version with the same blob and
    // consumes the upload.
    let replaced = data
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset_id.clone(),
                expected_version: v1.clone(),
                root_id: None,
                upload_id: Some(upload.upload_id.clone()),
                source: "replacement.png".to_string(),
                files: None,
                frame_structure: None,
                reuse_frame_structure: Some(true),
                dry_run: None,
            },
            Some("replace-upload-1"),
        )
        .expect("replace formal");
    assert!(replaced.applied);
    assert_eq!(replaced.previous_version_id, v1);
    let v2 = replaced.current_version_id.clone();
    assert_ne!(v2, v1);
    let version = replaced.version.as_ref().unwrap();
    assert_eq!(version.origin, VersionOrigin::ReplaceContent);
    assert_eq!(version.version_number, 2);
    assert_eq!(
        version.file_refs[0].blob_sha256,
        asset_v1.version.file_refs[0].blob_sha256
    );
    assert_eq!(version.frame_map, asset_v1.version.frame_map);
    assert_eq!(version.sequences, asset_v1.version.sequences);
    // Audit detail records reused_frame_structure.
    wait_until("replace audit", || {
        let events = admin
            .admin_audit_read(&AuditReadParams {
                asset_id: Some(asset_id.clone()),
                command: Some("assets.replace_content".to_string()),
                limit: Some(100),
                ..AuditReadParams::default()
            })
            .expect("audit");
        events
            .events
            .iter()
            .any(|event| event.detail.get("reused_frame_structure") == Some(&json!(true)))
    });
    let upload_status: String = {
        let db = open_db(&workspace.library);
        db.query_row(
            "SELECT status FROM upload_sessions WHERE upload_id = ?1",
            rusqlite::params![upload.upload_id],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert_eq!(upload_status, "consumed");

    // Incompatible reuse (smaller replacement) returns the frame error and
    // does not change the asset.
    let small_png = encode_png(64, 64, &samples::static_rgba());
    let upload2 = admin
        .admin_upload_session_create(
            &CreateUploadSessionParams {
                session_id: Some(session.session.session_id.clone()),
                target_placement: None,
                ttl_seconds: None,
            },
            None,
        )
        .expect("create upload2");
    upload_chunked(&mut admin, &upload2.upload_id, "small.png", &small_png);
    admin
        .admin_upload_session_seal(
            &UploadSealParams {
                upload_id: upload2.upload_id.clone(),
            },
            None,
        )
        .expect("seal2");
    let incompatible = expect_api_error(data.assets_replace_content(
        &ReplaceContentParams {
            asset_id: asset_id.clone(),
            expected_version: v2.clone(),
            root_id: None,
            upload_id: Some(upload2.upload_id.clone()),
            source: "small.png".to_string(),
            files: None,
            frame_structure: None,
            reuse_frame_structure: Some(true),
            dry_run: Some(true),
        },
        None,
    ));
    assert_eq!(incompatible.code, ErrorCode::InvalidRequest);
    assert_eq!(
        incompatible.details.get("reason").and_then(Value::as_str),
        Some("grid_out_of_bounds")
    );
    assert!(incompatible.details.contains_key("source_file_ordinal"));
    assert!(incompatible.details.contains_key("slot_index"));
    assert!(incompatible.details.contains_key("frame_key"));
    // Dry run failure did not consume upload2.
    let upload2_info = admin
        .admin_upload_session_list(&ListUploadSessionsParams::default())
        .expect("list2");
    assert_eq!(
        upload2_info
            .sessions
            .iter()
            .find(|session| session.upload_id == upload2.upload_id)
            .unwrap()
            .status,
        UploadSessionStatus::Sealed
    );

    // Stale expected_version is rejected.
    let stale = expect_api_error(data.assets_replace_content(
        &ReplaceContentParams {
            asset_id: asset_id.clone(),
            expected_version: v1,
            root_id: Some(root_id.clone()),
            upload_id: None,
            source: SampleCode::A.relative_path().to_string(),
            files: None,
            frame_structure: Some(single_spec()),
            reuse_frame_structure: None,
            dry_run: Some(true),
        },
        None,
    ));
    assert_eq!(stale.code, ErrorCode::StaleVersion);

    // Old version previews remain readable after the replace.
    let old_preview = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: Some(asset_v1.version.version_id.clone()),
            kind: PreviewKind::SlotOverlay,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("old overlay preview");
    let read_old = admin
        .previews_read(&PreviewReadParams {
            preview_id: old_preview.preview_id,
            max_size: None,
        })
        .expect("read old preview");
    assert_eq!(read_old.preview.version_id, asset_v1.version.version_id);

    // Current search returns only the new current version.
    let card = admin
        .assets_search(&SearchParams {
            query: Some("阶段3测试".to_string()),
            ..SearchParams::default()
        })
        .expect("search");
    let card = card
        .items
        .iter()
        .find(|card| card.asset_id == asset_id)
        .expect("asset in search");
    assert_eq!(card.version_id, v2);

    proc.stop();
}

// ---------------------------------------------------------------------------
// set_frame_structure / two-session acceptance
// ---------------------------------------------------------------------------

fn fps_spec(fps: f64) -> FrameStructureSpec {
    let mut structure = samples::sample_frame_structure(SampleCode::A);
    structure.sequences.as_mut().unwrap()[0].fps = Some(fps);
    structure
}

#[test]
fn set_frame_structure_diff_versions_acceptance_and_tag_invalidation() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let session1 = issue_session(&mut admin, "session-one", CapabilityTier::FullContentWrite);
    let session2 = issue_session(&mut admin, "session-two", CapabilityTier::FullContentWrite);
    let mut s1 = ApiClient::connect_data(&workspace.runtime, &session1.token).expect("s1");
    let mut s2 = ApiClient::connect_data(&workspace.runtime, &session2.token).expect("s2");

    let plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id.clone()),
                None,
                vec![manifest_item(
                    SampleCode::A.relative_path(),
                    None,
                    samples::sample_frame_structure(SampleCode::A),
                )],
                None,
            ),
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
    let job = wait_job(&mut admin, &commit.job_id);
    let result = match job.result.unwrap() {
        JobResult::ImportCommit(result) => result,
        other => panic!("{other:?}"),
    };
    let asset_id = result.items[0].asset_id.clone().unwrap();
    let v1 = result.items[0].version_id.clone().unwrap();
    let initial = get_asset(&mut admin, &asset_id);
    let blob_sha = initial.version.file_refs[0].blob_sha256.clone();

    // Dry-run FPS-only change produces a diff and plan without changing state.
    let dry = s1
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: asset_id.clone(),
                expected_version: v1.clone(),
                frame_structure: fps_spec(24.0),
                dry_run: Some(true),
            },
            None,
        )
        .expect("dry set");
    assert!(!dry.applied);
    assert!(dry.changed);
    assert_eq!(dry.status, SetFrameStructureStatus::WouldUpdate);
    assert_eq!(dry.current_version_id, v1);
    assert_eq!(dry.previous_version_id, v1);
    assert!(dry.version.is_none());
    assert!(dry.plan.is_some());
    assert!(!dry.diff.mode_changed);
    assert!(!dry.diff.grid_changed);
    assert_eq!(dry.diff.sequences_changed.len(), 1);
    assert_eq!(dry.diff.sequences_changed[0].name, "default");
    assert_eq!(dry.diff.sequences_changed[0].fields, vec!["fps"]);
    assert_eq!(get_asset(&mut admin, &asset_id).current_version_id, v1);

    // Unchanged dry run reports would_unchanged.
    let unchanged_dry = s1
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: asset_id.clone(),
                expected_version: v1.clone(),
                frame_structure: samples::sample_frame_structure(SampleCode::A),
                dry_run: Some(true),
            },
            None,
        )
        .expect("unchanged dry");
    assert!(!unchanged_dry.changed);
    assert_eq!(
        unchanged_dry.status,
        SetFrameStructureStatus::WouldUnchanged
    );
    assert!(!unchanged_dry.diff.changed);

    // Invalid structure is rejected with frame error details.
    let mut bad = samples::sample_frame_structure(SampleCode::A);
    bad.grid.as_mut().unwrap().cell = [100, 100];
    let invalid = expect_api_error(s1.assets_set_frame_structure(
        &SetFrameStructureParams {
            asset_id: asset_id.clone(),
            expected_version: v1.clone(),
            frame_structure: bad,
            dry_run: Some(true),
        },
        None,
    ));
    assert_eq!(invalid.code, ErrorCode::InvalidRequest);
    assert_eq!(
        invalid.details.get("reason").and_then(Value::as_str),
        Some("grid_out_of_bounds")
    );

    // Formal FPS-only change creates a structure_update version with same blob.
    let updated = s2
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: asset_id.clone(),
                expected_version: v1.clone(),
                frame_structure: fps_spec(24.0),
                dry_run: None,
            },
            Some("set-structure-1"),
        )
        .expect("formal set");
    assert!(updated.applied);
    assert_eq!(updated.status, SetFrameStructureStatus::Updated);
    assert_eq!(updated.previous_version_id, v1);
    let v2 = updated.current_version_id.clone();
    assert_ne!(v2, v1);
    assert_eq!(updated.new_version_id.as_deref(), Some(v2.as_str()));
    let version = updated.version.as_ref().unwrap();
    assert_eq!(version.origin, VersionOrigin::StructureUpdate);
    assert_eq!(version.version_number, 2);
    assert_eq!(version.file_refs[0].blob_sha256, blob_sha);
    assert_eq!(version.sequences[0].fps, Some(24.0));
    assert_eq!(version.frame_map.mode, FrameStructureMode::Grid);
    // Audit detail carries diff info.
    let audit = admin
        .admin_audit_read(&AuditReadParams {
            asset_id: Some(asset_id.clone()),
            command: Some("assets.set_frame_structure".to_string()),
            limit: Some(10),
            ..AuditReadParams::default()
        })
        .expect("audit");
    assert_eq!(audit.events.len(), 1);
    assert_eq!(audit.events[0].detail["diff_changed"], json!(true));

    // Unchanged formal call creates no new version and no new audit.
    let unchanged = s2
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: asset_id.clone(),
                expected_version: v2.clone(),
                frame_structure: fps_spec(24.0),
                dry_run: None,
            },
            Some("set-structure-2"),
        )
        .expect("unchanged set");
    assert_eq!(unchanged.status, SetFrameStructureStatus::Unchanged);
    assert!(!unchanged.applied);
    assert!(!unchanged.changed);
    assert_eq!(get_asset(&mut admin, &asset_id).current_version_id, v2);
    let audit = admin
        .admin_audit_read(&AuditReadParams {
            asset_id: Some(asset_id.clone()),
            command: Some("assets.set_frame_structure".to_string()),
            limit: Some(10),
            ..AuditReadParams::default()
        })
        .expect("audit");
    assert_eq!(audit.events.len(), 1);

    // Two-session acceptance: session1 still holds v1; writing with stale
    // expected_version conflicts and reports the new current version.
    let stale = expect_api_error(s1.assets_set_frame_structure(
        &SetFrameStructureParams {
            asset_id: asset_id.clone(),
            expected_version: v1.clone(),
            frame_structure: fps_spec(30.0),
            dry_run: Some(true),
        },
        None,
    ));
    assert_eq!(stale.code, ErrorCode::StaleVersion);
    assert_eq!(
        stale.details["current"]["current_version_id"].as_str(),
        Some(v2.as_str())
    );

    // Old version previews and content remain reproducible.
    let old_preview = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: Some(v1.clone()),
            kind: PreviewKind::SlotOverlay,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("old preview");
    assert_eq!(old_preview.version_id, v1);
    assert_eq!(old_preview.frames.len(), 8);
    let old_content = admin
        .content_read(&ContentReadParams {
            asset_id: asset_id.clone(),
            version_id: Some(v1.clone()),
            file_role: None,
            ordinal: None,
            offset: None,
            max_bytes: Some(16),
        })
        .expect("old content");
    assert_eq!(old_content.version_id, v1);
    assert_eq!(old_content.sha256, blob_sha);

    // Restore_version back to v1 creates a new restore version; history stays.
    let restore_dry = s1
        .assets_restore_version(
            &RestoreVersionParams {
                asset_id: asset_id.clone(),
                expected_version: v2.clone(),
                version_id: v1.clone(),
                dry_run: Some(true),
            },
            None,
        )
        .expect("restore dry");
    assert!(restore_dry.changed);
    assert_eq!(restore_dry.status, RestoreVersionStatus::WouldRestore);
    assert_eq!(restore_dry.restored_from_version_id, v1);
    let restore_plan = restore_dry.plan.as_ref().unwrap();
    assert_eq!(restore_plan.sequences[0].fps, Some(12.0));
    let restored = s1
        .assets_restore_version(
            &RestoreVersionParams {
                asset_id: asset_id.clone(),
                expected_version: v2.clone(),
                version_id: v1.clone(),
                dry_run: None,
            },
            Some("restore-v1"),
        )
        .expect("restore formal");
    assert!(restored.applied);
    assert_eq!(restored.status, RestoreVersionStatus::Restored);
    let v3 = restored.current_version_id.clone();
    assert_ne!(v3, v1);
    assert_ne!(v3, v2);
    let restored_version = restored.version.as_ref().unwrap();
    assert_eq!(restored_version.origin, VersionOrigin::Restore);
    assert_eq!(restored_version.version_number, 3);
    assert_eq!(restored_version.sequences[0].fps, Some(12.0));
    assert_eq!(restored_version.file_refs[0].blob_sha256, blob_sha);
    // Restoring the current version is unchanged.
    let restore_same = s1
        .assets_restore_version(
            &RestoreVersionParams {
                asset_id: asset_id.clone(),
                expected_version: v3.clone(),
                version_id: v3.clone(),
                dry_run: None,
            },
            None,
        )
        .expect("restore same");
    assert_eq!(restore_same.status, RestoreVersionStatus::Unchanged);
    assert!(!restore_same.changed);
    assert_eq!(get_asset(&mut admin, &asset_id).current_version_id, v3);
    // v2 remains readable.
    let v2_content = admin
        .content_read(&ContentReadParams {
            asset_id: asset_id.clone(),
            version_id: Some(v2.clone()),
            file_role: None,
            ordinal: None,
            offset: Some(8),
            max_bytes: Some(8),
        })
        .expect("v2 content");
    assert_eq!(v2_content.version_id, v2);

    // Tag promotion invalidation on structure update: seed a promoted tag on
    // the current version, then change structure.
    let current = get_asset(&mut admin, &asset_id);
    {
        let db = open_db(&workspace.library);
        let mut tags = current.metadata.fields.tags.clone();
        tags.push("自动晋升".to_string());
        let tags_json = serde_json::to_string(&tags).unwrap();
        db.execute(
            "UPDATE assets SET tags_json = ?1 WHERE asset_id = ?2",
            rusqlite::params![tags_json, asset_id],
        )
        .unwrap();
        let source_json = json!({
            "kind": "system",
            "written_at": "2026-12-19T00:00:00Z",
            "based_on_version_id": v3,
            "review_status": "unreviewed",
            "policy": "tag_promotion",
            "promotion_batch": "auto"
        })
        .to_string();
        db.execute(
            "INSERT INTO metadata_field_sources(asset_id, field, source_json)
             VALUES (?1, 'tags', ?2)
             ON CONFLICT(asset_id, field) DO UPDATE SET source_json = excluded.source_json",
            rusqlite::params![asset_id, source_json],
        )
        .unwrap();
        db.execute(
            "INSERT INTO tag_promotions(
                batch_key, asset_id, version_id, from_revision, to_revision, tags_json,
                source_json, created_at
             ) VALUES ('auto', ?1, ?2, 1, 2, '[\"自动晋升\"]', '{}', '2026-12-19T00:00:00Z')",
            rusqlite::params![asset_id, v3],
        )
        .unwrap();
    }
    let before_revision = get_asset(&mut admin, &asset_id).metadata_revision;
    let real_change = s1
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: asset_id.clone(),
                expected_version: v3.clone(),
                frame_structure: fps_spec(15.0),
                dry_run: None,
            },
            Some("set-structure-4"),
        )
        .expect("real set");
    assert!(real_change.changed);
    let invalidated_asset = get_asset(&mut admin, &asset_id);
    assert!(
        !invalidated_asset
            .metadata
            .fields
            .tags
            .contains(&"自动晋升".to_string())
    );
    assert_eq!(invalidated_asset.metadata_revision, before_revision + 1);

    // Restore_version also invalidates tags promoted for the replaced version.
    let current_version = invalidated_asset.current_version_id.clone();
    {
        let db = open_db(&workspace.library);
        let mut tags = invalidated_asset.metadata.fields.tags.clone();
        tags.push("恢复失效".to_string());
        let tags_json = serde_json::to_string(&tags).unwrap();
        db.execute(
            "UPDATE assets SET tags_json = ?1 WHERE asset_id = ?2",
            rusqlite::params![tags_json, asset_id],
        )
        .unwrap();
        let source_json = json!({
            "kind": "system",
            "written_at": "2026-12-19T00:00:00Z",
            "based_on_version_id": current_version,
            "review_status": "unreviewed",
            "policy": "tag_promotion",
            "promotion_batch": "auto"
        })
        .to_string();
        db.execute(
            "INSERT INTO metadata_field_sources(asset_id, field, source_json)
             VALUES (?1, 'tags', ?2)
             ON CONFLICT(asset_id, field) DO UPDATE SET source_json = excluded.source_json",
            rusqlite::params![asset_id, source_json],
        )
        .unwrap();
        db.execute(
            "INSERT INTO tag_promotions(
                batch_key, asset_id, version_id, from_revision, to_revision, tags_json,
                source_json, created_at
             ) VALUES ('auto', ?1, ?2, 1, 2, '[\"恢复失效\"]', '{}', '2026-12-19T00:00:00Z')",
            rusqlite::params![asset_id, current_version],
        )
        .unwrap();
    }
    let before_restore_revision = get_asset(&mut admin, &asset_id).metadata_revision;
    let restore_after_seed = admin
        .assets_restore_version(
            &RestoreVersionParams {
                asset_id: asset_id.clone(),
                expected_version: current_version.clone(),
                version_id: v1.clone(),
                dry_run: None,
            },
            None,
        )
        .expect("restore invalidating");
    assert!(restore_after_seed.applied);
    let after_restore_asset = get_asset(&mut admin, &asset_id);
    assert!(
        !after_restore_asset
            .metadata
            .fields
            .tags
            .contains(&"恢复失效".to_string())
    );
    assert_eq!(
        after_restore_asset.metadata_revision,
        before_restore_revision + 1
    );
    proc.stop();
}

// ---------------------------------------------------------------------------
// assets.move
// ---------------------------------------------------------------------------

#[test]
fn move_assets_placement_uniqueness_conflicts_and_events() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let first = import_static(
        &mut admin,
        &root_id,
        MetadataFields {
            title: Some("first-move".to_string()),
            ..MetadataFields::default()
        },
    );
    let second = import_single_via_root(&mut admin, &root_id, SampleCode::A.relative_path());

    // Dry run move.
    let dry = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: Some(true),
                items: vec![MoveAssetItem {
                    asset_id: first.asset_id.clone(),
                    expected_version: None,
                    expected_placement: Some(Placement {
                        path: "/".to_string(),
                    }),
                    placement: Placement {
                        path: "/characters/hero".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("move dry");
    assert_eq!(dry.status, BatchStatus::Succeeded);
    assert_eq!(dry.items[0].status, MoveAssetItemStatus::WouldMove);
    assert!(dry.items[0].changed);
    assert!(!dry.items[0].applied);
    assert_eq!(
        dry.items[0].placement.as_ref().unwrap().path,
        "/characters/hero"
    );
    assert_eq!(get_asset(&mut admin, &first.asset_id).placement.path, "/");

    // Pause index so the move outbox entry stays queued for inspection.
    admin
        .admin_maintenance_pause_index(None)
        .expect("pause index for move");
    // Formal move keeps metadata revision and version unchanged.
    let before = get_asset(&mut admin, &first.asset_id);
    let moved = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: first.asset_id.clone(),
                    expected_version: Some(first.version_id.clone()),
                    expected_placement: Some(Placement {
                        path: "/".to_string(),
                    }),
                    placement: Placement {
                        path: "/characters/hero".to_string(),
                    },
                }],
            },
            Some("move-1"),
        )
        .expect("move");
    assert_eq!(moved.items[0].status, MoveAssetItemStatus::Moved);
    assert!(moved.items[0].applied);
    let after = get_asset(&mut admin, &first.asset_id);
    assert_eq!(after.placement.path, "/characters/hero");
    assert_eq!(after.metadata_revision, before.metadata_revision);
    assert_eq!(after.current_version_id, first.version_id);
    {
        let db = open_db(&workspace.library);
        let kinds: Vec<String> = {
            let mut statement = db
                .prepare(
                    "SELECT kind FROM outbox
                     WHERE acknowledged_at IS NULL AND payload_json LIKE ?1 ORDER BY id ASC",
                )
                .unwrap();
            statement
                .query_map(rusqlite::params![format!("%{}%", first.asset_id)], |row| {
                    row.get(0)
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<String>>>()
                .unwrap()
        };
        assert!(kinds.contains(&"derived.metadata_stats".to_string()));
    }
    admin
        .admin_maintenance_resume_index(None)
        .expect("resume index after move");
    // Event and audit detail include placements.
    let events = admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("events");
    let moved_event = events
        .events
        .iter()
        .find(|event| {
            event.event_type == "asset.moved"
                && event.data.get("asset_id").and_then(Value::as_str) == Some(&first.asset_id)
        })
        .expect("asset.moved event");
    assert_eq!(
        moved_event.data["placement"]["path"],
        json!("/characters/hero")
    );
    assert_eq!(moved_event.data["previous_placement"]["path"], json!("/"));
    let audit = admin
        .admin_audit_read(&AuditReadParams {
            asset_id: Some(first.asset_id.clone()),
            command: Some("assets.move".to_string()),
            ..AuditReadParams::default()
        })
        .expect("audit");
    assert_eq!(audit.events.len(), 1);
    assert_eq!(
        audit.events[0].detail["placement"]["path"],
        json!("/characters/hero")
    );

    // Implicit nested path allowed; moving another asset to an occupied path conflicts.
    let nested = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: second.asset_id.clone(),
                    expected_version: None,
                    expected_placement: None,
                    placement: Placement {
                        path: "/characters/hero/idle".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("nested move");
    assert_eq!(nested.items[0].status, MoveAssetItemStatus::Moved);
    let conflict = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: Some(true),
                items: vec![MoveAssetItem {
                    asset_id: second.asset_id.clone(),
                    expected_version: None,
                    expected_placement: None,
                    placement: Placement {
                        path: "/characters/hero".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("conflict move");
    assert_eq!(conflict.items[0].status, MoveAssetItemStatus::Failed);
    let error = conflict.items[0].error.as_ref().unwrap();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("placement_conflict")
    );
    assert_eq!(
        error
            .details
            .get("current_asset_id")
            .and_then(Value::as_str),
        Some(first.asset_id.as_str())
    );

    // Root is shared; both can move to root.
    let root_move = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![
                    MoveAssetItem {
                        asset_id: first.asset_id.clone(),
                        expected_version: None,
                        expected_placement: None,
                        placement: Placement {
                            path: "/".to_string(),
                        },
                    },
                    MoveAssetItem {
                        asset_id: second.asset_id.clone(),
                        expected_version: None,
                        expected_placement: None,
                        placement: Placement {
                            path: "/".to_string(),
                        },
                    },
                ],
            },
            None,
        )
        .expect("root move");
    assert_eq!(root_move.status, BatchStatus::Succeeded);
    assert!(
        root_move
            .items
            .iter()
            .all(|item| item.status == MoveAssetItemStatus::Moved)
    );
    assert_eq!(get_asset(&mut admin, &first.asset_id).placement.path, "/");
    assert_eq!(get_asset(&mut admin, &second.asset_id).placement.path, "/");

    // Unchanged move.
    let unchanged = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: first.asset_id.clone(),
                    expected_version: None,
                    expected_placement: None,
                    placement: Placement {
                        path: "/".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("unchanged move");
    assert_eq!(unchanged.items[0].status, MoveAssetItemStatus::Unchanged);
    assert!(!unchanged.items[0].changed);

    // expected_placement mismatch, stale version, invalid path, trashed, purged.
    let move_to_new = MoveAssetItem {
        asset_id: first.asset_id.clone(),
        expected_version: None,
        expected_placement: Some(Placement {
            path: "/not-current".to_string(),
        }),
        placement: Placement {
            path: "/new-place".to_string(),
        },
    };
    let expected_changed = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![move_to_new.clone()],
            },
            None,
        )
        .expect("expected placement");
    let err = expected_changed.items[0].error.as_ref().unwrap();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("placement_changed")
    );
    assert_eq!(err.details["current"]["placement"]["path"], json!("/"));

    let stale = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: first.asset_id.clone(),
                    expected_version: Some("00000000-0000-0000-0000-000000000000".to_string()),
                    expected_placement: None,
                    placement: Placement {
                        path: "/stale".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("stale");
    assert_eq!(
        stale.items[0].error.as_ref().unwrap().code,
        ErrorCode::StaleVersion
    );

    let invalid_path = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: first.asset_id.clone(),
                    expected_version: None,
                    expected_placement: None,
                    placement: Placement {
                        path: "/trailing/".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("invalid path");
    let err = invalid_path.items[0].error.as_ref().unwrap();
    assert_eq!(err.code, ErrorCode::InvalidRequest);
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("invalid_placement_path")
    );

    // Trashed asset cannot move.
    admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: first.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash");
    let trashed = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: first.asset_id.clone(),
                    expected_version: None,
                    expected_placement: None,
                    placement: Placement {
                        path: "/x".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("trashed move");
    assert_eq!(
        trashed.items[0]
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("asset_not_active")
    );

    // Purged asset returns not_found with asset_purged.
    admin
        .admin_retention_purge(
            &PurgeRetentionParams {
                dry_run: None,
                items: vec![PurgeRetentionItem {
                    asset_id: second.asset_id.clone(),
                    expected_version: None,
                }],
            },
            None,
        )
        .expect("purge");
    let purged = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: second.asset_id.clone(),
                    expected_version: None,
                    expected_placement: None,
                    placement: Placement {
                        path: "/x".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("purged move");
    let err = purged.items[0].error.as_ref().unwrap();
    assert_eq!(err.code, ErrorCode::NotFound);
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("asset_purged")
    );
    proc.stop();
}

// ---------------------------------------------------------------------------
// Lifecycle with paused index, restore placement and purge markers
// ---------------------------------------------------------------------------

#[test]
fn lifecycle_restore_with_index_paused_placement_conflict_and_purge_markers() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    // Unique PNGs give deterministic search terms and independent blobs.
    let mut png_a = empty_rgba(32, 32);
    fill_rect(&mut png_a, 32, 4, 4, 24, 24, [10, 20, 30, 255]);
    write_png(&workspace.samples_root, "life/a.png", 32, 32, &png_a);
    let mut png_b = empty_rgba(32, 32);
    fill_rect(&mut png_b, 32, 4, 4, 24, 24, [200, 20, 30, 255]);
    write_png(&workspace.samples_root, "life/b.png", 32, 32, &png_b);

    let plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id.clone()),
                None,
                vec![
                    ImportManifestItem {
                        source: "life/a.png".to_string(),
                        files: None,
                        metadata: Some(MetadataFields {
                            title: Some("paused-index-alpha".to_string()),
                            ..MetadataFields::default()
                        }),
                        placement: None,
                        frame_structure: Some(single_spec()),
                    },
                    ImportManifestItem {
                        source: "life/b.png".to_string(),
                        files: None,
                        metadata: Some(MetadataFields {
                            title: Some("paused-index-beta".to_string()),
                            ..MetadataFields::default()
                        }),
                        placement: None,
                        frame_structure: Some(single_spec()),
                    },
                ],
                None,
            ),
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
    let job = wait_job(&mut admin, &commit.job_id);
    let result = match job.result.unwrap() {
        JobResult::ImportCommit(result) => result,
        other => panic!("{other:?}"),
    };
    let asset_a = result.items[0].asset_id.clone().unwrap();
    let asset_b = result.items[1].asset_id.clone().unwrap();

    // Warm the on-demand preview cache before pausing derived processing.
    let warm_preview = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_a.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("warm preview");
    admin
        .previews_read(&PreviewReadParams {
            preview_id: warm_preview.preview_id,
            max_size: None,
        })
        .expect("warm preview read");
    // Pause index/outbox consumption; search visibility still follows authority.
    admin
        .admin_maintenance_pause_index(Some("pause-index"))
        .expect("pause index");
    assert!(search_asset_ids(&mut admin, "paused-index-alpha").contains(&asset_a));
    let trash = admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_a.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash");
    assert_eq!(trash.items[0].status, LifecycleItemStatus::Trashed);
    assert!(
        trash.items[0]
            .lifecycle
            .as_ref()
            .unwrap()
            .trashed_at
            .is_some()
    );
    assert!(!search_asset_ids(&mut admin, "paused-index-alpha").contains(&asset_a));
    // Trashed previews remain readable.
    let preview = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_a.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("trashed preview");
    let read = admin
        .previews_read(&PreviewReadParams {
            preview_id: preview.preview_id,
            max_size: None,
        })
        .expect("read trashed preview");
    assert_eq!(read.mime, "image/png");
    // Trash outbox entry stays queued while index is paused.
    let outbox_kinds = |asset_id: &str| -> Vec<String> {
        let db = open_db(&workspace.library);
        let mut statement = db
            .prepare(
                "SELECT kind FROM outbox WHERE acknowledged_at IS NULL AND payload_json LIKE ?1
                 ORDER BY id ASC",
            )
            .unwrap();
        statement
            .query_map(rusqlite::params![format!("%{asset_id}%")], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<String>>>()
            .unwrap()
    };
    assert!(outbox_kinds(&asset_a).contains(&"derived.lifecycle_stats".to_string()));

    // Restore clears trash timestamps and schedules metadata/version/preview refresh.
    let restore = admin
        .assets_restore(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_a.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("restore");
    assert_eq!(restore.items[0].status, LifecycleItemStatus::Restored);
    assert_eq!(restore.items[0].placement.as_ref().unwrap().path, "/");
    let restored = get_asset(&mut admin, &asset_a);
    assert_eq!(restored.lifecycle.status, LifecycleState::Active);
    assert!(restored.lifecycle.trashed_at.is_none());
    assert!(restored.lifecycle.purge_after.is_none());
    assert!(search_asset_ids(&mut admin, "paused-index-alpha").contains(&asset_a));
    let kinds = outbox_kinds(&asset_a);
    assert!(kinds.contains(&"derived.metadata_stats".to_string()));
    assert!(kinds.contains(&"derived.version_stats".to_string()));
    assert!(kinds.contains(&"derived.preview".to_string()));
    admin
        .admin_maintenance_resume_index(None)
        .expect("resume index");

    // Restore placement conflict and explicit override placement.
    admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: asset_a.clone(),
                    expected_version: None,
                    expected_placement: None,
                    placement: Placement {
                        path: "/p1".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("move a /p1");
    admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_a.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash a again");
    admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: vec![MoveAssetItem {
                    asset_id: asset_b.clone(),
                    expected_version: None,
                    expected_placement: None,
                    placement: Placement {
                        path: "/p1".to_string(),
                    },
                }],
            },
            None,
        )
        .expect("move b to /p1");
    let conflict = admin
        .assets_restore(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_a.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("restore conflict");
    assert_eq!(conflict.status, BatchStatus::Failed);
    let err = conflict.items[0].error.as_ref().unwrap();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("placement_conflict")
    );
    assert_eq!(
        err.details.get("current_asset_id").and_then(Value::as_str),
        Some(asset_b.as_str())
    );
    assert_eq!(
        get_asset(&mut admin, &asset_a).lifecycle.status,
        LifecycleState::Trashed
    );
    let override_restore = admin
        .assets_restore(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_a.clone(),
                    expected_version: None,
                    placement: Some(Placement {
                        path: "/p2".to_string(),
                    }),
                }],
            },
            None,
        )
        .expect("restore override");
    assert_eq!(
        override_restore.items[0].status,
        LifecycleItemStatus::Restored
    );
    assert_eq!(
        override_restore.items[0].placement.as_ref().unwrap().path,
        "/p2"
    );
    assert_eq!(get_asset(&mut admin, &asset_a).placement.path, "/p2");
    assert_eq!(get_asset(&mut admin, &asset_b).placement.path, "/p1");

    // Trash must reject a placement field per item.
    let trash_with_placement = admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_a.clone(),
                    expected_version: None,
                    placement: Some(Placement {
                        path: "/x".to_string(),
                    }),
                }],
            },
            None,
        )
        .expect("trash placement");
    let err = trash_with_placement.items[0].error.as_ref().unwrap();
    assert_eq!(err.code, ErrorCode::InvalidRequest);
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("field_not_allowed")
    );

    // Purge via admin retention; subsequent operations report asset_purged.
    admin
        .admin_retention_purge(
            &PurgeRetentionParams {
                dry_run: None,
                items: vec![PurgeRetentionItem {
                    asset_id: asset_a.clone(),
                    expected_version: None,
                }],
            },
            None,
        )
        .expect("purge a");
    let get = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_a.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get purged");
    assert!(!get.items[0].ok);
    assert_eq!(
        get.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    let purged_restore = admin
        .assets_restore(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_a.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("restore purged");
    let err = purged_restore.items[0].error.as_ref().unwrap();
    assert_eq!(err.code, ErrorCode::NotFound);
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("asset_purged")
    );
    let purged_trash = admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset_a.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash purged");
    assert_eq!(
        purged_trash.items[0]
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("asset_purged")
    );
    let purged_preview = expect_api_error(admin.previews_get(&PreviewsGetParams {
        asset_id: asset_a.clone(),
        version_id: None,
        kind: PreviewKind::Frame,
        sequence: None,
        frame_key: None,
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(purged_preview.code, ErrorCode::NotFound);
    proc.stop();
}

// ---------------------------------------------------------------------------
// Retention policy, controlled clock and early purge
// ---------------------------------------------------------------------------

fn blob_path_for(library: &Path, sha256: &str) -> PathBuf {
    library
        .join("blobs")
        .join(&sha256[..2])
        .join(&sha256[2..4])
        .join(sha256)
}

fn asset_get_item(admin: &mut ApiClient, asset_id: &str) -> AssetGetItemResult {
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
        .into_iter()
        .next()
        .unwrap()
}

#[test]
fn retention_clock_expiry_shared_blob_worker_and_admin_controls() {
    let workspace = make_workspace();
    let day1 = "2026-01-01T00:00:00Z";
    let day6 = "2026-01-07T00:00:00Z";
    let day7 = "2026-01-08T00:00:00Z";
    for (name, seed) in [("shared", 1u32), ("adjust", 2), ("early", 3), ("worker", 4)] {
        let mut rgba = empty_rgba(24, 24);
        fill_rect(&mut rgba, 24, 2, 2, 20, 20, [seed as u8 * 40, 60, 90, 255]);
        let path = format!("ret/{name}.png");
        write_png(&workspace.samples_root, &path, 24, 24, &rgba);
    }
    let env_day1 = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", day1),
    ];
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &env_day1,
    );
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let shared_a = import_single_via_root(&mut admin, &root_id, "ret/shared.png");
    let shared_b = import_single_via_root(&mut admin, &root_id, "ret/shared.png");
    let adjust = import_single_via_root(&mut admin, &root_id, "ret/adjust.png");
    let early = import_single_via_root(&mut admin, &root_id, "ret/early.png");
    let worker = import_single_via_root(&mut admin, &root_id, "ret/worker.png");
    let shared_asset = get_asset(&mut admin, &shared_a.asset_id);
    let shared_blob_sha = shared_asset.version.file_refs[0].blob_sha256.clone();
    let adjust_asset = get_asset(&mut admin, &adjust.asset_id);
    let adjust_blob_sha = adjust_asset.version.file_refs[0].blob_sha256.clone();
    let early_asset = get_asset(&mut admin, &early.asset_id);
    let early_blob_sha = early_asset.version.file_refs[0].blob_sha256.clone();
    let worker_asset = get_asset(&mut admin, &worker.asset_id);
    let worker_blob_sha = worker_asset.version.file_refs[0].blob_sha256.clone();
    assert_eq!(
        shared_blob_sha,
        get_asset(&mut admin, &shared_b.asset_id).version.file_refs[0].blob_sha256
    );
    let blob_path = blob_path_for(&workspace.library, &shared_blob_sha);
    assert!(blob_path.exists());

    // Collect shares the same blob with shared_a; membership disappears on purge.
    let collection = admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Create {
                    name: "retention-col".to_string(),
                    description: None,
                }],
            },
            None,
        )
        .expect("create collection");
    let collection_id = collection.operations[0].collection_id.clone().unwrap();
    admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::AddMembers {
                    collection_id: collection_id.clone(),
                    asset_ids: vec![shared_a.asset_id.clone()],
                }],
            },
            None,
        )
        .expect("add member");
    let listed = admin
        .collections_list(&CollectionsListParams::default())
        .expect("list collections");
    assert_eq!(listed.collections[0].member_count, 1);

    // Default policy.
    let default_policy = admin.admin_retention_get().expect("retention get");
    assert_eq!(default_policy.trash_retention_seconds, 604800);
    assert!(default_policy.updated_at.is_none());
    let invalid = expect_api_error(admin.admin_retention_set(
        &SetRetentionPolicyParams {
            trash_retention_seconds: 31_536_001,
        },
        None,
    ));
    assert_eq!(invalid.code, ErrorCode::InvalidRequest);
    assert_eq!(
        invalid.details.get("field").and_then(Value::as_str),
        Some("trash_retention_seconds")
    );
    assert_eq!(
        invalid.details.get("reason").and_then(Value::as_str),
        Some("out_of_range")
    );

    // Trash shared A/B, adjust and worker.
    let trashed = admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![
                    LifecycleItemRequest {
                        asset_id: shared_a.asset_id.clone(),
                        expected_version: None,
                        placement: None,
                    },
                    LifecycleItemRequest {
                        asset_id: shared_b.asset_id.clone(),
                        expected_version: None,
                        placement: None,
                    },
                    LifecycleItemRequest {
                        asset_id: adjust.asset_id.clone(),
                        expected_version: None,
                        placement: None,
                    },
                    LifecycleItemRequest {
                        asset_id: worker.asset_id.clone(),
                        expected_version: None,
                        placement: None,
                    },
                ],
            },
            None,
        )
        .expect("trash batch");
    assert_eq!(trashed.status, BatchStatus::Succeeded);
    for item in &trashed.items {
        assert_eq!(item.status, LifecycleItemStatus::Trashed);
        assert_eq!(
            item.lifecycle.as_ref().unwrap().purge_after.as_deref(),
            Some("2026-01-08T00:00:00Z")
        );
    }

    // Dry-run early purge reports planned status and changes nothing.
    let early_dry = admin
        .admin_retention_purge(
            &PurgeRetentionParams {
                dry_run: Some(true),
                items: vec![
                    PurgeRetentionItem {
                        asset_id: shared_a.asset_id.clone(),
                        expected_version: None,
                    },
                    PurgeRetentionItem {
                        asset_id: early.asset_id.clone(),
                        expected_version: None,
                    },
                ],
            },
            None,
        )
        .expect("early dry");
    assert_eq!(early_dry.status, BatchStatus::Succeeded);
    assert_eq!(early_dry.items[0].status, PurgeItemStatus::WouldPurge);
    assert!(early_dry.items[0].changed);
    assert!(!early_dry.items[0].applied);
    assert_eq!(
        early_dry.items[0].lifecycle.as_ref().unwrap().status,
        LifecycleState::Trashed
    );
    assert_eq!(
        early_dry.items[1].lifecycle.as_ref().unwrap().status,
        LifecycleState::Active
    );
    assert!(blob_path.exists());

    // Formal purge of shared A: blob stays because shared B is still a valid reference.
    let purge_a = admin
        .admin_retention_purge(
            &PurgeRetentionParams {
                dry_run: None,
                items: vec![PurgeRetentionItem {
                    asset_id: shared_a.asset_id.clone(),
                    expected_version: None,
                }],
            },
            Some("purge-a"),
        )
        .expect("purge a");
    assert_eq!(purge_a.items[0].status, PurgeItemStatus::Purged);
    assert_eq!(
        purge_a.items[0].lifecycle.as_ref().unwrap().status,
        LifecycleState::Purged
    );
    assert!(
        blob_path.exists(),
        "shared blob must stay while shared B references it"
    );
    let collections = admin
        .collections_list(&CollectionsListParams::default())
        .expect("collections after purge");
    assert_eq!(collections.collections[0].member_count, 0);
    let purge_audit = admin
        .admin_audit_read(&AuditReadParams {
            asset_id: Some(shared_a.asset_id.clone()),
            command: Some("admin.retention.purge".to_string()),
            ..AuditReadParams::default()
        })
        .expect("purge audit");
    assert_eq!(purge_audit.events.len(), 1);
    assert_eq!(
        purge_audit.events[0].detail["previous_lifecycle"],
        json!("trashed")
    );
    assert_eq!(
        purge_audit.events[0].detail["purge_after"],
        json!("2026-01-08T00:00:00Z")
    );
    let events = admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .expect("events");
    let purge_event = events
        .events
        .iter()
        .find(|event| {
            event.event_type == "asset.purged"
                && event.data.get("asset_id").and_then(Value::as_str)
                    == Some(shared_a.asset_id.as_str())
        })
        .expect("asset.purged event");
    assert_eq!(purge_event.data["reason"], json!("admin_purge"));
    assert_eq!(purge_event.data["actor"]["adapter"], json!("admin"));
    assert_eq!(
        purge_event.data["actor"]["principal_id"],
        json!("local-admin")
    );
    assert!(purge_event.data.get("token").is_none());

    // Purge shared B; now the shared blob is collected.
    admin
        .admin_retention_purge(
            &PurgeRetentionParams {
                dry_run: None,
                items: vec![PurgeRetentionItem {
                    asset_id: shared_b.asset_id.clone(),
                    expected_version: None,
                }],
            },
            None,
        )
        .expect("purge b");
    assert!(
        !blob_path.exists(),
        "last reference purge must collect shared blob"
    );

    // Early purge of an active asset.
    let purge_early = admin
        .admin_retention_purge(
            &PurgeRetentionParams {
                dry_run: None,
                items: vec![PurgeRetentionItem {
                    asset_id: early.asset_id.clone(),
                    expected_version: Some(early.version_id.clone()),
                }],
            },
            None,
        )
        .expect("purge active");
    assert_eq!(purge_early.items[0].status, PurgeItemStatus::Purged);
    assert!(!blob_path_for(&workspace.library, &early_blob_sha).exists());
    let early_audit = admin
        .admin_audit_read(&AuditReadParams {
            asset_id: Some(early.asset_id.clone()),
            command: Some("admin.retention.purge".to_string()),
            ..AuditReadParams::default()
        })
        .expect("early audit");
    assert_eq!(
        early_audit.events[0].detail["previous_lifecycle"],
        json!("active")
    );

    // Retention set shortens/lengthens deadlines and audits actual changes only.
    let set_short = admin
        .admin_retention_set(
            &SetRetentionPolicyParams {
                trash_retention_seconds: 86_400,
            },
            Some("retention-short"),
        )
        .expect("set short");
    assert_eq!(set_short.trash_retention_seconds, 86_400);
    let updated_at = set_short.updated_at.clone().expect("updated_at");
    let adjust_after_short = get_asset(&mut admin, &adjust.asset_id);
    assert_eq!(
        adjust_after_short.lifecycle.purge_after.as_deref(),
        Some("2026-01-02T00:00:00Z")
    );
    let worker_after_short = get_asset(&mut admin, &worker.asset_id);
    assert_eq!(
        worker_after_short.lifecycle.purge_after.as_deref(),
        Some("2026-01-02T00:00:00Z")
    );
    // Same value is idempotent: no audit and no updated_at change.
    let set_same = admin
        .admin_retention_set(
            &SetRetentionPolicyParams {
                trash_retention_seconds: 86_400,
            },
            None,
        )
        .expect("set same");
    assert_eq!(set_same.updated_at.as_deref(), Some(updated_at.as_str()));
    let set_long = admin
        .admin_retention_set(
            &SetRetentionPolicyParams {
                trash_retention_seconds: 20 * 86_400,
            },
            None,
        )
        .expect("set long");
    assert_eq!(set_long.trash_retention_seconds, 20 * 86_400);
    assert_eq!(
        get_asset(&mut admin, &adjust.asset_id)
            .lifecycle
            .purge_after
            .as_deref(),
        Some("2026-01-21T00:00:00Z")
    );
    let set_back = admin
        .admin_retention_set(
            &SetRetentionPolicyParams {
                trash_retention_seconds: 604_800,
            },
            None,
        )
        .expect("set back");
    assert_eq!(set_back.trash_retention_seconds, 604_800);
    assert_eq!(
        get_asset(&mut admin, &adjust.asset_id)
            .lifecycle
            .purge_after
            .as_deref(),
        Some("2026-01-08T00:00:00Z")
    );
    let set_audits = admin
        .admin_audit_read(&AuditReadParams {
            command: Some("admin.retention.set".to_string()),
            result: Some(AuditOutcome::Ok),
            limit: Some(100),
            ..AuditReadParams::default()
        })
        .expect("set audits");
    assert_eq!(set_audits.events.len(), 3);
    assert_eq!(set_audits.events[0].detail["previous"], json!(604800));
    assert_eq!(set_audits.events[0].detail["new"], json!(86400));
    assert_eq!(set_audits.events[0].detail["updated_assets"], json!(2));
    proc.stop();

    // Day 6 (2026-01-07): still retained.
    let env_day6 = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", day6),
    ];
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &env_day6,
    );
    admin
        .admin_maintenance_gc(&GcParams::default(), None)
        .expect("gc day6");
    let adjust_day6 = asset_get_item(&mut admin, &adjust.asset_id);
    assert!(adjust_day6.ok, "day 6 asset must be retained");
    assert_eq!(
        adjust_day6.asset.unwrap().lifecycle.status,
        LifecycleState::Trashed
    );
    assert!(blob_path_for(&workspace.library, &adjust_blob_sha).exists());
    proc.stop();

    // Exact day 7: restart and let the worker retention task purge, then GC.
    let env_day7 = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", day7),
    ];
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &env_day7,
    );
    wait_until("worker expiry purge", || {
        let a = asset_get_item(&mut admin, &adjust.asset_id);
        let w = asset_get_item(&mut admin, &worker.asset_id);
        !a.ok && !w.ok
    });
    wait_until("worker auto gc", || {
        !blob_path_for(&workspace.library, &adjust_blob_sha).exists()
            && !blob_path_for(&workspace.library, &worker_blob_sha).exists()
    });
    proc.stop();
}

#[test]
fn detect_uneven_margins_non_divisible_rows_hold_and_premultiplied() {
    let workspace = make_workspace();
    // Uneven margins: 2x2 cells of 20x20, gap 4, margin left 7 / top 5.
    let mut uneven = empty_rgba(80, 56);
    for row in 0..2u32 {
        for column in 0..2u32 {
            fill_rect(
                &mut uneven,
                80,
                7 + column * 24,
                5 + row * 24,
                20,
                20,
                [30 + (column as u8) * 40, 80 + (row as u8) * 50, 120, 255],
            );
        }
    }
    write_png(&workspace.samples_root, "syn/uneven.png", 80, 56, &uneven);

    // Non-divisible: 3x1 cells of 60x64 with gap 4 and 6px margins.
    let mut nondiv = empty_rgba(200, 64);
    for column in 0..3u32 {
        fill_rect(
            &mut nondiv,
            200,
            6 + column * 64,
            0,
            60,
            64,
            [50 + (column as u8) * 50, 100, 150, 255],
        );
    }
    write_png(&workspace.samples_root, "syn/nondiv.png", 200, 64, &nondiv);

    // Direction rows: 2x2 opaque cells with differing corner patterns.
    let mut directions = empty_rgba(64, 64);
    for row in 0..2u32 {
        for column in 0..2u32 {
            let x = 2 + column * 32;
            let y = 2 + row * 32;
            fill_rect(&mut directions, 64, x, y, 28, 28, [180, 180, 180, 255]);
            // Cut a transparent arrow notch pointing in a row/column direction.
            if column == 0 {
                fill_rect(&mut directions, 64, x + 12, y + 4, 4, 10, [0, 0, 0, 0]);
            } else {
                fill_rect(&mut directions, 64, x + 4, y + 12, 10, 4, [0, 0, 0, 0]);
            }
            if row == 1 {
                fill_rect(&mut directions, 64, x + 18, y + 18, 6, 6, [0, 0, 0, 0]);
            }
        }
    }
    write_png(
        &workspace.samples_root,
        "syn/directions.png",
        64,
        64,
        &directions,
    );

    // Trailing hold frames: 4 cells in one row, last two identical content.
    let mut hold = empty_rgba(112, 30);
    let mut cell = empty_rgba(24, 24);
    fill_rect(&mut cell, 24, 2, 2, 20, 20, [220, 100, 40, 255]);
    fill_rect(&mut cell, 24, 8, 8, 8, 8, [10, 20, 200, 255]);
    for index in 0..4u32 {
        let x = 4 + index * 28;
        for y in 0..24u32 {
            for cx in 0..24u32 {
                let src = ((y as usize) * 24 + cx as usize) * 4;
                let dst = (((2 + y) as usize) * 112 + (x + cx) as usize) * 4;
                let mut px = cell[src..src + 4].to_vec();
                if index == 2 || index == 3 {
                    // Last two frames are identical hold frames, still distinct slots.
                    px[0] = 230;
                }
                hold[dst..dst + 4].copy_from_slice(&px);
            }
        }
    }
    write_png(&workspace.samples_root, "syn/hold.png", 112, 30, &hold);

    // Premultiplied-alpha style pixels with semi-transparent content.
    let mut premul = empty_rgba(60, 60);
    for row in 0..2u32 {
        for column in 0..2u32 {
            let x = 4 + column * 28;
            let y = 4 + row * 28;
            for py in 0..24u32 {
                for px in 0..24u32 {
                    let alpha: u8 = if (px + py) % 2 == 0 { 180 } else { 255 };
                    let r = (alpha as u16 * 200 / 255) as u8;
                    let g = (alpha as u16 * 100 / 255) as u8;
                    let b = (alpha as u16 * 50 / 255) as u8;
                    let index = (((y + py) as usize) * 60 + (x + px) as usize) * 4;
                    premul[index..index + 4].copy_from_slice(&[r, g, b, alpha]);
                }
            }
        }
    }
    write_png(&workspace.samples_root, "syn/premul.png", 60, 60, &premul);

    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);

    let uneven_result = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id.clone()),
            upload_id: None,
            source: "syn/uneven.png".to_string(),
        })
        .expect("detect uneven");
    let first = uneven_result
        .candidates
        .iter()
        .find(|candidate| candidate.source_kind == FrameStructureCandidateSource::Detected)
        .expect("detected uneven");
    let grid = detect_candidate_grid(first);
    // Offset/gap layouts are no longer emitted as regular grids; only
    // full-image divisions (origin 0, gap 0) are candidates.
    assert_eq!((grid.columns, grid.rows), (1, 2));
    assert_eq!(grid.origin, [0, 0]);
    assert_eq!(grid.cell, [80, 28]);
    assert_eq!(grid.gap, [0, 0]);

    let nondiv_result = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id.clone()),
            upload_id: None,
            source: "syn/nondiv.png".to_string(),
        })
        .expect("detect nondiv");
    let first = nondiv_result
        .candidates
        .iter()
        .find(|candidate| candidate.source_kind == FrameStructureCandidateSource::Detected)
        .expect("detected nondiv");
    let grid = detect_candidate_grid(first);
    assert_eq!((grid.columns, grid.rows), (3, 1));
    assert_eq!(grid.origin, [0, 0]);
    assert_eq!(grid.cell, [66, 64]);
    assert_eq!(grid.gap, [0, 0]);
    assert_eq!(
        first.frame_structure.sequences.as_ref().unwrap()[0]
            .frames
            .len(),
        3
    );

    let directions_result = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id.clone()),
            upload_id: None,
            source: "syn/directions.png".to_string(),
        })
        .expect("detect directions");
    let first = directions_result
        .candidates
        .iter()
        .find(|candidate| candidate.source_kind == FrameStructureCandidateSource::Detected)
        .expect("detected directions");
    let grid = detect_candidate_grid(first);
    assert_eq!((grid.columns, grid.rows), (2, 2));
    assert_eq!(
        first.frame_structure.sequences.as_ref().unwrap()[0]
            .frames
            .len(),
        4
    );

    let hold_result = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id.clone()),
            upload_id: None,
            source: "syn/hold.png".to_string(),
        })
        .expect("detect hold");
    let first = hold_result
        .candidates
        .iter()
        .find(|candidate| candidate.source_kind == FrameStructureCandidateSource::Detected)
        .expect("detected hold");
    let grid = detect_candidate_grid(first);
    assert_eq!((grid.columns, grid.rows), (4, 1));
    let sequence = &first.frame_structure.sequences.as_ref().unwrap()[0];
    assert_eq!(sequence.frames.len(), 4);
    assert!(sequence.frames.contains(&"f03".to_string()));
    assert!(
        first
            .warnings
            .iter()
            .any(|warning| warning.code == "timing_assumed")
    );

    let premul_result = admin
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: Some(root_id),
            upload_id: None,
            source: "syn/premul.png".to_string(),
        })
        .expect("detect premul");
    let first = premul_result
        .candidates
        .iter()
        .find(|candidate| candidate.source_kind == FrameStructureCandidateSource::Detected)
        .expect("detected premul");
    let grid = detect_candidate_grid(first);
    assert_eq!((grid.columns, grid.rows), (2, 2));
    assert_eq!(grid.origin, [0, 0]);
    assert_eq!(grid.cell, [30, 30]);
    assert_eq!(grid.gap, [0, 0]);
    proc.stop();
}

#[test]
fn detect_via_upload_session_and_atlas_rotated_trimmed() {
    let workspace = make_workspace();
    let mut atlas = empty_rgba(64, 32);
    // Rotated trimmed frame: rect 8x10 -> rotated content 10x8 inside 12x12 canvas.
    fill_rect(&mut atlas, 64, 0, 0, 8, 10, [250, 10, 10, 255]);
    fill_rect(&mut atlas, 64, 16, 0, 9, 9, [10, 250, 10, 255]);
    let atlas_png = encode_png(64, 32, &atlas);
    let atlas_json = json!({
        "frames": [
            {
                "filename": "a",
                "frame": { "x": 0, "y": 0, "w": 8, "h": 10 },
                "rotated": true,
                "trimmed": true,
                "spriteSourceSize": { "x": 1, "y": 2, "w": 10, "h": 8 },
                "sourceSize": { "w": 12, "h": 12 }
            },
            {
                "filename": "b",
                "frame": { "x": 16, "y": 0, "w": 8, "h": 8 },
                "rotated": false,
                "trimmed": false,
                "sourceSize": { "w": 8, "h": 8 }
            }
        ]
    });
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let session = issue_session(&mut admin, "detector", CapabilityTier::FullContentWrite);
    let other = issue_session(
        &mut admin,
        "other-detector",
        CapabilityTier::FullContentWrite,
    );
    let mut data =
        ApiClient::connect_data(&workspace.runtime, &session.token).expect("data detect");
    let mut other_client =
        ApiClient::connect_data(&workspace.runtime, &other.token).expect("other detect");

    let upload = admin
        .admin_upload_session_create(
            &CreateUploadSessionParams {
                session_id: Some(session.session.session_id.clone()),
                target_placement: None,
                ttl_seconds: None,
            },
            None,
        )
        .expect("upload create");
    upload_chunked(&mut admin, &upload.upload_id, "atlas/rot.png", &atlas_png);
    upload_chunked(
        &mut admin,
        &upload.upload_id,
        "atlas/rot.json",
        serde_json::to_vec(&atlas_json).unwrap().as_slice(),
    );
    // Open upload cannot be used for detection.
    let not_sealed = expect_api_error(data.assets_frame_structure_detect(
        &DetectFrameStructureParams {
            root_id: None,
            upload_id: Some(upload.upload_id.clone()),
            source: "atlas/rot.png".to_string(),
        },
    ));
    assert_eq!(not_sealed.code, ErrorCode::Conflict);
    assert_eq!(
        not_sealed.details.get("reason").and_then(Value::as_str),
        Some("upload_not_sealed")
    );
    admin
        .admin_upload_session_seal(
            &UploadSealParams {
                upload_id: upload.upload_id.clone(),
            },
            None,
        )
        .expect("seal");
    // Non-bound session cannot use the upload, even for read-only detection.
    let hidden = expect_api_error(other_client.assets_frame_structure_detect(
        &DetectFrameStructureParams {
            root_id: None,
            upload_id: Some(upload.upload_id.clone()),
            source: "atlas/rot.png".to_string(),
        },
    ));
    assert_eq!(hidden.code, ErrorCode::NotFound);

    let detected = data
        .assets_frame_structure_detect(&DetectFrameStructureParams {
            root_id: None,
            upload_id: Some(upload.upload_id.clone()),
            source: "atlas/rot.png".to_string(),
        })
        .expect("detect upload");
    assert_eq!(
        detected.candidates[0].source_kind,
        FrameStructureCandidateSource::AtlasDescription
    );
    assert_eq!(detected.candidates[0].candidate_id, "description");
    let spec = &detected.candidates[0].frame_structure;
    assert_eq!(spec.mode, FrameStructureMode::Explicit);
    let frames = spec.frames.as_ref().unwrap();
    assert_eq!(frames[0].rect.unwrap().width, 8);
    assert_eq!(frames[0].rotated, Some(true));
    assert_eq!(
        frames[0].trim,
        Some(Rect {
            x: 1,
            y: 2,
            width: 10,
            height: 8
        })
    );
    assert_eq!(
        frames[0].source_size,
        Some(Size {
            width: 12,
            height: 12
        })
    );
    assert_eq!(frames[1].rotated, None);
    assert_eq!(spec.sequences.as_ref().unwrap()[0].fps, Some(12.0));
    assert!(
        detected.candidates[0]
            .warnings
            .iter()
            .any(|warning| warning.code == "timing_assumed")
    );
    // Rotated/trimmed description also normalizes to a valid summary.
    assert_eq!(detected.candidates[0].frame_structure_summary.slot_count, 2);
    proc.stop();
}

#[test]
fn schema_v11_migrates_to_v12_with_backup_and_backfill() {
    let workspace = make_workspace();
    let env_day1 = [
        ("SHIORI_ALLOW_TEST_FAULTS", "1"),
        ("SHIORI_TEST_CLOCK_RFC3339", "2026-01-01T00:00:00Z"),
    ];
    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &env_day1,
    );
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let asset = import_static(
        &mut admin,
        &root_id,
        MetadataFields {
            title: Some("migrate-v12".to_string()),
            ..MetadataFields::default()
        },
    );
    admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![LifecycleItemRequest {
                    asset_id: asset.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash before downgrade");
    proc.stop();

    {
        let db = open_db(&workspace.library);
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS upload_files;
             DROP TABLE IF EXISTS upload_sessions;
             ALTER TABLE import_drafts DROP COLUMN upload_id;
             ALTER TABLE import_drafts DROP COLUMN source_kind;
             ALTER TABLE assets DROP COLUMN trashed_at_epoch;
             DELETE FROM settings WHERE key IN ('trash_retention_seconds', 'retention_updated_at');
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
             DELETE FROM schema_migrations WHERE version IN (12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23);",
        )
        .expect("downgrade schema to v11");
    }
    let meta_path = workspace.library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(11);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();

    let (proc, mut admin) = CoreProc::start_env(
        &workspace.library,
        &workspace.runtime,
        &workspace.log,
        &env_day1,
    );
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
        backup_name.starts_with("migration-v11-to-v23-"),
        "{backup_name}"
    );
    {
        let db = open_db(&workspace.library);
        let epoch: i64 = db
            .query_row(
                "SELECT trashed_at_epoch FROM assets WHERE asset_id = ?1",
                rusqlite::params![asset.asset_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(epoch, 1_767_225_600);
        let retention: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'trash_retention_seconds'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(retention, "604800");
        let has_upload_tables: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table'
                 AND name IN ('upload_sessions', 'upload_files')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(has_upload_tables, 2);
        let draft_has_columns: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('import_drafts')
                 WHERE name IN ('source_kind', 'upload_id')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(draft_has_columns, 2);
    }
    let policy = admin.admin_retention_get().expect("retention get");
    assert_eq!(policy.trash_retention_seconds, 604800);
    let item = asset_get_item(&mut admin, &asset.asset_id);
    assert!(item.ok);
    assert_eq!(
        item.asset.unwrap().lifecycle.status,
        LifecycleState::Trashed
    );
    proc.stop();
}

// ---------------------------------------------------------------------------
// version-bound AI metadata invalidation
// ---------------------------------------------------------------------------

#[test]
fn version_change_invalidates_stale_ai_fields_and_keeps_human_values() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let ai_session = issue_session(&mut admin, "ai-describer", CapabilityTier::MetadataWrite);
    let mut ai = ApiClient::connect_data(&workspace.runtime, &ai_session.token).expect("ai client");
    let human_session = admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Human,
                id: "human-describer".to_string(),
                display_name: None,
            },
            adapter: "cli".to_string(),
            client_name: None,
            tier: Some(CapabilityTier::MetadataWrite),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue human session");
    let mut human =
        ApiClient::connect_data(&workspace.runtime, &human_session.token).expect("human client");

    let grid_plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id.clone()),
                None,
                vec![manifest_item(
                    SampleCode::A.relative_path(),
                    None,
                    samples::sample_frame_structure(SampleCode::A),
                )],
                None,
            ),
            None,
        )
        .expect("plan grid");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: grid_plan.draft_id,
            },
            None,
        )
        .expect("commit grid");
    let job = wait_job(&mut admin, &commit.job_id);
    let JobResult::ImportCommit(imported) = job.result.expect("job result") else {
        panic!("expected import_commit");
    };
    let asset_id = imported.items[0].asset_id.clone().unwrap();
    let version_id = imported.items[0].version_id.clone().unwrap();

    let check_invalidated =
        |admin: &mut ApiClient, ai: &mut ApiClient, word: &str, asset_id: &str| {
            let detail = get_asset(admin, asset_id);
            assert!(detail.metadata.fields.description.is_none());
            let source = detail
                .metadata
                .field_sources
                .get("description")
                .expect("description source");
            assert_eq!(source.policy.as_deref(), Some("version_invalidate"));
            assert_eq!(
                source.based_on_version_id.as_deref(),
                Some(detail.current_version_id.as_str())
            );
            let history = detail.metadata.history.last().expect("history");
            assert!(
                history
                    .changes
                    .iter()
                    .any(|change| change.field == "description" && change.after.is_null())
            );
            let found = settings_search(admin, Some(word));
            assert!(
                found.iter().all(|hit| hit != asset_id),
                "stale hit for {word}"
            );
            let missing = admin
                .assets_search(&SearchParams {
                    filters: SearchFilters {
                        missing_fields: Some(vec!["description".to_string()]),
                        ..SearchFilters::default()
                    },
                    ..SearchParams::default()
                })
                .expect("missing search");
            assert!(missing.items.iter().any(|card| card.asset_id == asset_id));
            let coverage = admin
                .analysis_coverage(&AnalysisCoverageParams {
                    asset_ids: Some(vec![asset_id.to_string()]),
                    collection_id: None,
                })
                .expect("coverage");
            assert_eq!(coverage.authoritative_descriptions.covered, 0);
            let pre = fill_description(
                ai,
                asset_id,
                detail.metadata_revision,
                &detail.current_version_id,
                "新版可重新补写 boundword",
                true,
            );
            assert!(pre.items[0].ok, "{:?}", pre.items[0].error);
            assert_eq!(pre.items[0].status, UpdateMetadataItemStatus::WouldUpdate);
            assert_eq!(pre.items[0].changed_fields, vec!["description"]);
            assert!(pre.items[0].skipped_fields.is_empty());
        };

    // 1) Write on v1, then FPS-only structure update -> v2 invalidates it.
    let v1_detail = get_asset(&mut admin, &asset_id);
    let written = fill_description(
        &mut ai,
        &asset_id,
        v1_detail.metadata_revision,
        &version_id,
        "旧画面描述 oldword",
        false,
    );
    assert!(written.items[0].applied);
    assert_eq!(
        search_asset_ids(&mut admin, "oldword"),
        vec![asset_id.clone()]
    );
    let detail = get_asset(&mut admin, &asset_id);
    assert_eq!(
        detail.metadata.field_sources["description"]
            .based_on_version_id
            .as_deref(),
        Some(version_id.as_str())
    );
    assert_eq!(
        detail.metadata.field_sources["description"].kind,
        FieldSourceKind::Ai
    );

    let mut spec = samples::sample_frame_structure(SampleCode::A);
    spec.sequences.as_mut().unwrap()[0].fps = Some(24.0);
    let changed = admin
        .assets_set_frame_structure(
            &SetFrameStructureParams {
                asset_id: asset_id.clone(),
                expected_version: version_id.clone(),
                frame_structure: spec,
                dry_run: None,
            },
            None,
        )
        .expect("fps update");
    assert_eq!(changed.status, SetFrameStructureStatus::Updated);
    let v2 = changed.new_version_id.clone().expect("v2");
    assert_ne!(v2, version_id);
    check_invalidated(&mut admin, &mut ai, "oldword", &asset_id);
    let audits = admin
        .admin_audit_read(&AuditReadParams {
            asset_id: Some(asset_id.clone()),
            command: Some("metadata.version_invalidate".to_string()),
            ..AuditReadParams::default()
        })
        .expect("audit");
    assert_eq!(audits.events.len(), 1);

    // Rewrite for v2, then replace content -> v3 invalidates it as well.
    let v2_detail = get_asset(&mut admin, &asset_id);
    let rewritten = fill_description(
        &mut ai,
        &asset_id,
        v2_detail.metadata_revision,
        &v2,
        "第二版描述 secondword",
        false,
    );
    assert!(rewritten.items[0].applied);
    assert_eq!(
        search_asset_ids(&mut admin, "secondword"),
        vec![asset_id.clone()]
    );
    let replaced = admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset_id.clone(),
                expected_version: v2.clone(),
                root_id: Some(root_id.clone()),
                upload_id: None,
                source: SampleCode::D.relative_path().to_string(),
                files: None,
                frame_structure: Some(single_spec()),
                reuse_frame_structure: None,
                dry_run: None,
            },
            None,
        )
        .expect("replace content");
    let v3 = replaced.new_version_id.clone().expect("v3");
    check_invalidated(&mut admin, &mut ai, "secondword", &asset_id);

    // New version can be filled again; restoring an old version invalidates it.
    let v3_detail = get_asset(&mut admin, &asset_id);
    let rewritten = fill_description(
        &mut ai,
        &asset_id,
        v3_detail.metadata_revision,
        &v3,
        "第三版描述 thirdword",
        false,
    );
    assert!(rewritten.items[0].applied);
    assert_eq!(
        search_asset_ids(&mut admin, "thirdword"),
        vec![asset_id.clone()]
    );
    let restored = admin
        .assets_restore_version(
            &RestoreVersionParams {
                asset_id: asset_id.clone(),
                expected_version: v3.clone(),
                version_id: version_id.clone(),
                dry_run: None,
            },
            None,
        )
        .expect("restore version");
    assert_eq!(restored.status, RestoreVersionStatus::Restored);
    check_invalidated(&mut admin, &mut ai, "thirdword", &asset_id);
    let new_detail = get_asset(&mut admin, &asset_id);
    let written = fill_description(
        &mut ai,
        &asset_id,
        new_detail.metadata_revision,
        &new_detail.current_version_id,
        "恢复后新版描述 newword",
        false,
    );
    assert!(written.items[0].applied);
    assert_eq!(
        search_asset_ids(&mut admin, "newword"),
        vec![asset_id.clone()]
    );
    let coverage = admin
        .analysis_coverage(&AnalysisCoverageParams {
            asset_ids: Some(vec![asset_id.clone()]),
            collection_id: None,
        })
        .expect("coverage after rewrite");
    assert_eq!(coverage.authoritative_descriptions.covered, 1);
    let audits = admin
        .admin_audit_read(&AuditReadParams {
            asset_id: Some(asset_id.clone()),
            command: Some("metadata.version_invalidate".to_string()),
            ..AuditReadParams::default()
        })
        .expect("audit all");
    assert_eq!(audits.events.len(), 3);

    // Human-written descriptions remain asset-level across version changes.
    let human_asset = import_single_via_root(&mut admin, &root_id, SampleCode::D.relative_path());
    let human_detail = get_asset(&mut admin, &human_asset.asset_id);
    let human_write = human
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: vec![UpdateMetadataItem {
                    asset_id: human_asset.asset_id.clone(),
                    expected_metadata_revision: human_detail.metadata_revision,
                    expected_version: Some(human_detail.current_version_id.clone()),
                    mode: Some(MetadataUpdateMode::FillMissing),
                    patch: MetadataPatch {
                        description: Some("人工维护 humanword".to_string()),
                        ..MetadataPatch::default()
                    },
                }],
            },
            None,
        )
        .expect("human description");
    assert!(human_write.items[0].applied);
    let replaced = admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: human_asset.asset_id.clone(),
                expected_version: human_detail.current_version_id.clone(),
                root_id: Some(root_id.clone()),
                upload_id: None,
                source: SampleCode::D.relative_path().to_string(),
                files: None,
                frame_structure: Some(single_spec()),
                reuse_frame_structure: None,
                dry_run: None,
            },
            None,
        )
        .expect("replace human asset");
    assert!(replaced.applied);
    let kept = get_asset(&mut admin, &human_asset.asset_id);
    assert_eq!(
        kept.metadata.fields.description.as_deref(),
        Some("人工维护 humanword")
    );
    assert_eq!(
        kept.metadata.field_sources["description"].kind,
        FieldSourceKind::Human
    );
    assert_eq!(
        search_asset_ids(&mut admin, "humanword"),
        vec![human_asset.asset_id.clone()]
    );
    proc.stop();
}

fn settings_search(admin: &mut ApiClient, query: Option<&str>) -> Vec<String> {
    admin
        .assets_search(&SearchParams {
            query: query.map(str::to_string),
            ..SearchParams::default()
        })
        .expect("search")
        .items
        .into_iter()
        .map(|item| item.asset_id)
        .collect()
}

// ---------------------------------------------------------------------------
// batch dry_run sequential conflict simulation
// ---------------------------------------------------------------------------

#[test]
fn batch_dry_run_simulates_sequential_state_changes() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let plan = admin
        .assets_import_plan(
            &plan_params(
                Some(root_id.clone()),
                None,
                (0..6)
                    .map(|_| manifest_item(SampleCode::D.relative_path(), None, single_spec()))
                    .collect(),
                None,
            ),
            None,
        )
        .expect("plan assets");
    assert_eq!(plan.status, BatchStatus::Succeeded);
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit assets");
    let job = wait_job(&mut admin, &commit.job_id);
    let JobResult::ImportCommit(result) = job.result.expect("job result") else {
        panic!("expected import_commit");
    };
    let ids: Vec<String> = result
        .items
        .iter()
        .map(|item| item.asset_id.clone().unwrap())
        .collect();
    let (a, b, c, d, e, f) = (
        ids[0].clone(),
        ids[1].clone(),
        ids[2].clone(),
        ids[3].clone(),
        ids[4].clone(),
        ids[5].clone(),
    );
    let version_of =
        |admin: &mut ApiClient, asset_id: &str| get_asset(admin, asset_id).current_version_id;

    // Two assets moved to the same empty path: dry run and formal agree.
    let same_path_items = vec![
        MoveAssetItem {
            asset_id: a.clone(),
            expected_version: Some(version_of(&mut admin, &a)),
            expected_placement: Some(Placement {
                path: "/".to_string(),
            }),
            placement: Placement {
                path: "/fx/same".to_string(),
            },
        },
        MoveAssetItem {
            asset_id: b.clone(),
            expected_version: Some(version_of(&mut admin, &b)),
            expected_placement: Some(Placement {
                path: "/".to_string(),
            }),
            placement: Placement {
                path: "/fx/same".to_string(),
            },
        },
    ];
    let move_dry = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: Some(true),
                items: same_path_items.clone(),
            },
            None,
        )
        .expect("move dry");
    assert_eq!((move_dry.success_count, move_dry.failure_count), (1, 1));
    assert_eq!(move_dry.items[0].status, MoveAssetItemStatus::WouldMove);
    let error = move_dry.items[1].error.as_ref().expect("second conflict");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("placement_conflict")
    );
    assert_eq!(get_asset(&mut admin, &a).placement.path, "/");
    assert_eq!(get_asset(&mut admin, &b).placement.path, "/");
    let move_formal = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: same_path_items,
            },
            None,
        )
        .expect("move formal");
    assert_eq!(
        (move_formal.success_count, move_formal.failure_count),
        (1, 1)
    );
    assert_eq!(move_formal.items[0].status, MoveAssetItemStatus::Moved);
    assert_eq!(
        move_formal.items[1]
            .error
            .as_ref()
            .and_then(|error| error.details.get("reason"))
            .and_then(Value::as_str),
        Some("placement_conflict")
    );
    assert_eq!(get_asset(&mut admin, &a).placement.path, "/fx/same");
    assert_eq!(get_asset(&mut admin, &b).placement.path, "/");

    // Two assets trashed then restored to the same empty path.
    admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![
                    LifecycleItemRequest {
                        asset_id: c.clone(),
                        expected_version: None,
                        placement: None,
                    },
                    LifecycleItemRequest {
                        asset_id: d.clone(),
                        expected_version: None,
                        placement: None,
                    },
                ],
            },
            None,
        )
        .expect("trash c and d");
    let restore_items = vec![
        LifecycleItemRequest {
            asset_id: c.clone(),
            expected_version: None,
            placement: Some(Placement {
                path: "/fx/restored".to_string(),
            }),
        },
        LifecycleItemRequest {
            asset_id: d.clone(),
            expected_version: None,
            placement: Some(Placement {
                path: "/fx/restored".to_string(),
            }),
        },
    ];
    let restore_dry = admin
        .assets_restore(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: Some(true),
                items: restore_items.clone(),
            },
            None,
        )
        .expect("restore dry");
    assert_eq!(
        (restore_dry.success_count, restore_dry.failure_count),
        (1, 1)
    );
    assert_eq!(
        restore_dry.items[0].status,
        LifecycleItemStatus::WouldRestore
    );
    assert_eq!(
        restore_dry.items[1]
            .error
            .as_ref()
            .and_then(|error| error.details.get("reason"))
            .and_then(Value::as_str),
        Some("placement_conflict")
    );
    assert_eq!(
        get_asset(&mut admin, &c).lifecycle.status,
        LifecycleState::Trashed
    );
    assert_eq!(
        get_asset(&mut admin, &d).lifecycle.status,
        LifecycleState::Trashed
    );
    let restore_formal = admin
        .assets_restore(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: restore_items,
            },
            None,
        )
        .expect("restore formal");
    assert_eq!(
        (restore_formal.success_count, restore_formal.failure_count),
        (1, 1)
    );
    assert_eq!(
        restore_formal.items[0].status,
        LifecycleItemStatus::Restored
    );
    assert_eq!(
        restore_formal.items[1]
            .error
            .as_ref()
            .and_then(|error| error.details.get("reason"))
            .and_then(Value::as_str),
        Some("placement_conflict")
    );
    assert_eq!(
        get_asset(&mut admin, &c).lifecycle.status,
        LifecycleState::Active
    );
    assert_eq!(get_asset(&mut admin, &c).placement.path, "/fx/restored");
    assert_eq!(
        get_asset(&mut admin, &d).lifecycle.status,
        LifecycleState::Trashed
    );

    // Non-conflicting move batch matches formal; restoring to an original path
    // now occupied by the first restored item conflicts in dry run too.
    let distinct_moves = vec![
        MoveAssetItem {
            asset_id: e.clone(),
            expected_version: Some(version_of(&mut admin, &e)),
            expected_placement: Some(Placement {
                path: "/".to_string(),
            }),
            placement: Placement {
                path: "/fx/orig-e".to_string(),
            },
        },
        MoveAssetItem {
            asset_id: f.clone(),
            expected_version: Some(version_of(&mut admin, &f)),
            expected_placement: Some(Placement {
                path: "/".to_string(),
            }),
            placement: Placement {
                path: "/fx/orig-f".to_string(),
            },
        },
    ];
    let distinct_dry = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: Some(true),
                items: distinct_moves.clone(),
            },
            None,
        )
        .expect("distinct move dry");
    assert_eq!(
        (distinct_dry.success_count, distinct_dry.failure_count),
        (2, 0)
    );
    assert!(
        distinct_dry
            .items
            .iter()
            .all(|item| item.status == MoveAssetItemStatus::WouldMove)
    );
    let distinct_formal = admin
        .assets_move(
            &MoveAssetsParams {
                dry_run: None,
                items: distinct_moves,
            },
            None,
        )
        .expect("distinct move formal");
    assert_eq!(
        (distinct_formal.success_count, distinct_formal.failure_count),
        (2, 0)
    );
    assert!(
        distinct_formal
            .items
            .iter()
            .all(|item| item.status == MoveAssetItemStatus::Moved)
    );
    admin
        .assets_trash(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![
                    LifecycleItemRequest {
                        asset_id: e.clone(),
                        expected_version: None,
                        placement: None,
                    },
                    LifecycleItemRequest {
                        asset_id: f.clone(),
                        expected_version: None,
                        placement: None,
                    },
                ],
            },
            None,
        )
        .expect("trash e and f");
    let occupancy_items = vec![
        LifecycleItemRequest {
            asset_id: e.clone(),
            expected_version: None,
            placement: Some(Placement {
                path: "/fx/orig-f".to_string(),
            }),
        },
        LifecycleItemRequest {
            asset_id: f.clone(),
            expected_version: None,
            placement: None,
        },
    ];
    let occupancy_dry = admin
        .assets_restore(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: Some(true),
                items: occupancy_items.clone(),
            },
            None,
        )
        .expect("occupancy restore dry");
    assert_eq!(
        (occupancy_dry.success_count, occupancy_dry.failure_count),
        (1, 1)
    );
    assert_eq!(
        occupancy_dry.items[0].status,
        LifecycleItemStatus::WouldRestore
    );
    assert_eq!(
        occupancy_dry.items[1]
            .error
            .as_ref()
            .and_then(|error| error.details.get("reason"))
            .and_then(Value::as_str),
        Some("placement_conflict")
    );
    let occupancy_formal = admin
        .assets_restore(
            &LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: occupancy_items,
            },
            None,
        )
        .expect("occupancy restore formal");
    assert_eq!(
        (
            occupancy_formal.success_count,
            occupancy_formal.failure_count
        ),
        (1, 1)
    );
    assert_eq!(
        occupancy_formal.items[0].status,
        LifecycleItemStatus::Restored
    );
    assert_eq!(
        occupancy_formal.items[1]
            .error
            .as_ref()
            .and_then(|error| error.details.get("reason"))
            .and_then(Value::as_str),
        Some("placement_conflict")
    );

    // Same asset, same expected revision twice: the second dry-run item sees
    // the first item's simulated revision and conflicts like the formal run.
    let a_view = get_asset(&mut admin, &a);
    let metadata_items = vec![
        UpdateMetadataItem {
            asset_id: a.clone(),
            expected_metadata_revision: a_view.metadata_revision,
            expected_version: Some(a_view.current_version_id.clone()),
            mode: None,
            patch: MetadataPatch {
                title: Some("预演标题".to_string()),
                ..MetadataPatch::default()
            },
        },
        UpdateMetadataItem {
            asset_id: a.clone(),
            expected_metadata_revision: a_view.metadata_revision,
            expected_version: Some(a_view.current_version_id.clone()),
            mode: None,
            patch: MetadataPatch {
                tags_add: Some(vec!["火花".to_string()]),
                ..MetadataPatch::default()
            },
        },
    ];
    let meta_dry = admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: Some(true),
                atomic: None,
                items: metadata_items.clone(),
            },
            None,
        )
        .expect("metadata dry");
    assert_eq!((meta_dry.success_count, meta_dry.failure_count), (1, 1));
    assert_eq!(
        meta_dry.items[0].status,
        UpdateMetadataItemStatus::WouldUpdate
    );
    assert_eq!(meta_dry.items[0].changed_fields, vec!["title"]);
    let stale = meta_dry.items[1].error.as_ref().expect("stale second item");
    assert_eq!(stale.code, ErrorCode::StaleRevision);
    assert_eq!(
        stale.details["current"]["metadata_revision"],
        json!(a_view.metadata_revision + 1)
    );
    assert_eq!(
        stale.details["current"]["metadata"]["fields"]["title"],
        json!("预演标题")
    );
    let unchanged = get_asset(&mut admin, &a);
    assert_eq!(unchanged.metadata_revision, a_view.metadata_revision);
    assert_ne!(unchanged.metadata.fields.title.as_deref(), Some("预演标题"));
    let meta_formal = admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: metadata_items,
            },
            None,
        )
        .expect("metadata formal");
    assert_eq!(
        (meta_formal.success_count, meta_formal.failure_count),
        (1, 1)
    );
    assert_eq!(
        meta_formal.items[0].status,
        UpdateMetadataItemStatus::Updated
    );
    let stale = meta_formal.items[1]
        .error
        .as_ref()
        .expect("stale second formal");
    assert_eq!(stale.code, ErrorCode::StaleRevision);
    assert_eq!(
        stale.details["current"]["metadata_revision"],
        json!(a_view.metadata_revision + 1)
    );
    assert_eq!(
        stale.details["current"]["metadata"]["fields"]["title"],
        json!("预演标题")
    );
    let updated = get_asset(&mut admin, &a);
    assert_eq!(updated.metadata.fields.title.as_deref(), Some("预演标题"));
    assert!(!updated.metadata.fields.tags.contains(&"火花".to_string()));

    // Non-conflicting metadata batch matches formal.
    let a_now = get_asset(&mut admin, &a);
    let c_now = get_asset(&mut admin, &c);
    let normal_items = vec![
        UpdateMetadataItem {
            asset_id: a.clone(),
            expected_metadata_revision: a_now.metadata_revision,
            expected_version: Some(a_now.current_version_id.clone()),
            mode: None,
            patch: MetadataPatch {
                title: Some("正式标题A".to_string()),
                ..MetadataPatch::default()
            },
        },
        UpdateMetadataItem {
            asset_id: c.clone(),
            expected_metadata_revision: c_now.metadata_revision,
            expected_version: Some(c_now.current_version_id.clone()),
            mode: None,
            patch: MetadataPatch {
                title: Some("正式标题C".to_string()),
                ..MetadataPatch::default()
            },
        },
    ];
    let normal_dry = admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: Some(true),
                atomic: None,
                items: normal_items.clone(),
            },
            None,
        )
        .expect("normal metadata dry");
    assert_eq!((normal_dry.success_count, normal_dry.failure_count), (2, 0));
    assert!(
        normal_dry
            .items
            .iter()
            .all(|item| item.status == UpdateMetadataItemStatus::WouldUpdate)
    );
    let normal_formal = admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                atomic: None,
                items: normal_items,
            },
            None,
        )
        .expect("normal metadata formal");
    assert_eq!(
        (normal_formal.success_count, normal_formal.failure_count),
        (2, 0)
    );
    assert!(
        normal_formal
            .items
            .iter()
            .all(|item| item.status == UpdateMetadataItemStatus::Updated)
    );

    // Collection dry_run also reflects earlier operations in the same batch.
    let created = admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations: vec![CollectionOperation::Create {
                    name: "预演顺序集合".to_string(),
                    description: None,
                }],
            },
            None,
        )
        .expect("create collection");
    let collection_id = created.operations[0].collection_id.clone().unwrap();
    let operations = vec![
        CollectionOperation::AddMembers {
            collection_id: collection_id.clone(),
            asset_ids: vec![a.clone()],
        },
        CollectionOperation::AddMembers {
            collection_id: collection_id.clone(),
            asset_ids: vec![a.clone()],
        },
    ];
    let coll_dry = admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: Some(true),
                atomic: None,
                operations: operations.clone(),
            },
            None,
        )
        .expect("collections dry");
    assert_eq!(
        coll_dry.operations[0].status,
        CollectionOperationStatus::WouldApply
    );
    assert_eq!(
        coll_dry.operations[1].status,
        CollectionOperationStatus::WouldUnchanged
    );
    let coll_formal = admin
        .collections_update(
            &CollectionsUpdateParams {
                dry_run: None,
                atomic: None,
                operations,
            },
            None,
        )
        .expect("collections formal");
    assert_eq!(
        coll_formal.operations[0].status,
        CollectionOperationStatus::Applied
    );
    assert_eq!(
        coll_formal.operations[1].status,
        CollectionOperationStatus::Unchanged
    );
    proc.stop();
}
