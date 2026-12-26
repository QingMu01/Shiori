use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::json;
use shiori_api::{
    AddImportRootParams, ApiClient, CandidateItemState, CandidateRefInput, CandidatesCreateParams,
    CandidatesPreviewParams, CapabilityTier, ClientError, ErrorCode, FrameSelector, FrameSpec,
    FrameStructureMode, FrameStructureSpec, GetJobParams, ImportCommitParams, ImportManifest,
    ImportManifestItem, ImportPlanParams, IssueSessionParams, JobResult, JobStatus, MetadataFields,
    Placement, PreviewBackground, PreviewKind, PreviewsGetParams, PrincipalKind, PrincipalRef,
    Rect, SequenceSpec,
};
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
        let deadline = Instant::now() + Duration::from_secs(12);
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
        let deadline = Instant::now() + Duration::from_secs(8);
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

fn expect_api_error<T: std::fmt::Debug>(result: Result<T, ClientError>) -> shiori_api::ApiError {
    match result {
        Ok(value) => panic!("expected API error, got {value:?}"),
        Err(ClientError::Api(error)) => error,
        Err(other) => panic!("expected API error, got {other:?}"),
    }
}

fn open_db(library: &Path) -> Connection {
    let conn = Connection::open(library.join("catalog.db")).expect("open catalog");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("busy timeout");
    conn
}

fn write_solid_png(path: &Path, width: u32, height: u32) {
    let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
    for (index, chunk) in rgba.chunks_mut(4).enumerate() {
        let level = 40 + ((index * 7) % 180) as u8;
        chunk.copy_from_slice(&[level, level.wrapping_add(20), level.wrapping_add(40), 255]);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    let mut output = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut output, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("png header");
        writer.write_image_data(&rgba).expect("png data");
    }
    fs::write(path, output).expect("write png");
}

fn frame(key: &str, x: u32, empty: bool) -> FrameSpec {
    FrameSpec {
        key: key.to_string(),
        source_file: None,
        source_file_ordinal: None,
        rect: Some(Rect {
            x,
            y: 0,
            width: 8,
            height: 8,
        }),
        rotated: None,
        trim: None,
        source_size: None,
        pivot: None,
        empty: Some(empty),
    }
}

fn explicit_spec(frames: Vec<FrameSpec>, sequence_frames: &[&str]) -> FrameStructureSpec {
    FrameStructureSpec {
        mode: FrameStructureMode::Explicit,
        grid: None,
        empty_keys: None,
        frames: Some(frames),
        sequences: Some(vec![SequenceSpec {
            name: "default".to_string(),
            frames: sequence_frames
                .iter()
                .map(|key| (*key).to_string())
                .collect(),
            fps: Some(12.0),
            frame_durations_ms: None,
            loop_play: false,
            pivot: None,
        }]),
    }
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

fn import_item(
    source: &str,
    title: &str,
    frame_structure: FrameStructureSpec,
) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files: None,
        metadata: Some(MetadataFields {
            title: Some(title.to_string()),
            ..MetadataFields::default()
        }),
        placement: Some(Placement {
            path: "/".to_string(),
        }),
        frame_structure: Some(frame_structure),
    }
}

fn wait_job(admin: &mut ApiClient, job_id: &str) -> shiori_api::JobView {
    let deadline = Instant::now() + Duration::from_secs(25);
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
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Workspace {
    _tmp: TempDir,
    library: PathBuf,
    runtime: PathBuf,
    proc: Option<CoreProc>,
    admin: ApiClient,
    samples_root: PathBuf,
}

impl Workspace {
    fn start() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let library = tmp.path().join("library");
        let runtime = tmp.path().join("runtime");
        let log = tmp.path().join("core.log");
        let samples_root = tmp.path().join("samples");
        fs::create_dir_all(&samples_root).expect("samples root");
        let (proc, admin) = CoreProc::start(&library, &runtime, &log);
        Self {
            _tmp: tmp,
            library,
            runtime,
            proc: Some(proc),
            admin,
            samples_root,
        }
    }

    fn root_id(&mut self) -> String {
        self.admin
            .admin_import_root_add(
                &AddImportRootParams {
                    path: self.samples_root.to_string_lossy().into_owned(),
                    label: Some("preview-selector".to_string()),
                },
                None,
            )
            .expect("add import root")
            .root
            .root_id
    }

    fn import(&mut self, items: Vec<ImportManifestItem>) -> Vec<(String, String)> {
        let root_id = self.root_id();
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
        assert_eq!(plan.failure_count, 0, "plan failed: {:?}", plan.items);
        let commit = self
            .admin
            .assets_import_commit(
                &ImportCommitParams {
                    draft_id: plan.draft_id,
                },
                None,
            )
            .expect("commit import");
        let job = wait_job(&mut self.admin, &commit.job_id);
        assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
        let JobResult::ImportCommit(result) = job.result.expect("job result") else {
            panic!("unexpected job result");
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

    fn issue_session(&mut self, subject: &str) -> ApiClient {
        let issued = self
            .admin
            .admin_session_issue(&IssueSessionParams {
                principal: PrincipalRef {
                    kind: PrincipalKind::Ai,
                    id: subject.to_string(),
                    display_name: None,
                },
                adapter: "test".to_string(),
                client_name: None,
                tier: Some(CapabilityTier::MetadataWrite),
                scope: None,
                ttl_seconds: Some(3600),
                quota: None,
            })
            .expect("issue session");
        ApiClient::connect_data(&self.runtime, issued.token).expect("connect data")
    }

    fn stop(&mut self) {
        if let Some(proc) = self.proc.take() {
            proc.stop();
        }
    }
}

fn set_version_stats_manifest(
    library: &Path,
    asset_id: &str,
    version_id: &str,
    manifest_json: &str,
) {
    let conn = open_db(library);
    conn.execute(
        "DELETE FROM derived_outputs WHERE version_id = ?1 AND output_kind = 'version_stats'",
        rusqlite::params![version_id],
    )
    .expect("delete old version_stats");
    conn.execute(
        "INSERT INTO derived_outputs(
            cache_key, output_kind, asset_id, version_id, processor_id, processor_version,
            relative_path, content_sha256, generated_at, manifest_json
         ) VALUES (?1, 'version_stats', ?2, ?3, 'shiori-derived-stats', '2', ?4, '', ?5, ?6)",
        rusqlite::params![
            format!("zz-preview-selector-{version_id}"),
            asset_id,
            version_id,
            "derived/stats/preview-selector.json",
            "2099-01-01T00:00:00Z",
            manifest_json,
        ],
    )
    .expect("insert version_stats");
}

fn preview_params(asset_id: &str, kind: PreviewKind) -> PreviewsGetParams {
    PreviewsGetParams {
        asset_id: asset_id.to_string(),
        version_id: None,
        kind,
        sequence: None,
        frame_key: None,
        frame_selector: None,
        background: Some(PreviewBackground::Checkerboard),
        columns: None,
    }
}

fn preview_frame_key(
    admin: &mut ApiClient,
    asset_id: &str,
    frame_selector: FrameSelector,
) -> shiori_api::PreviewManifest {
    let mut params = preview_params(asset_id, PreviewKind::Frame);
    params.frame_selector = Some(frame_selector);
    admin.previews_get(&params).expect("frame preview")
}

#[test]
fn frame_selector_representative_resolution_and_fallbacks() {
    let mut ws = Workspace::start();
    // Keep the derived worker from racing our injected version_stats rows.
    ws.admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");

    write_solid_png(&ws.samples_root.join("seq.png"), 24, 8);
    write_solid_png(&ws.samples_root.join("only_empty_first.png"), 24, 8);
    write_solid_png(&ws.samples_root.join("all_empty.png"), 16, 8);
    write_solid_png(&ws.samples_root.join("all_empty_no_f00.png"), 16, 8);
    write_solid_png(&ws.samples_root.join("single.png"), 8, 8);

    let imported = ws.import(vec![
        import_item(
            "seq.png",
            "sequence fallback",
            explicit_spec(
                vec![
                    frame("f00", 0, true),
                    frame("f01", 8, false),
                    frame("f02", 16, false),
                ],
                &["f00", "f02", "f01"],
            ),
        ),
        import_item(
            "only_empty_first.png",
            "framemap fallback",
            explicit_spec(
                vec![
                    frame("f00", 0, true),
                    frame("f01", 8, false),
                    frame("f02", 16, false),
                ],
                &["f00"],
            ),
        ),
        import_item(
            "all_empty.png",
            "all empty f00",
            explicit_spec(
                vec![frame("f00", 0, true), frame("f01", 8, true)],
                &["f00", "f01"],
            ),
        ),
        import_item(
            "all_empty_no_f00.png",
            "all empty no f00",
            explicit_spec(vec![frame("k0", 0, true), frame("k1", 8, true)], &["k0"]),
        ),
        import_item("single.png", "single image", single_spec()),
    ]);
    let seq_asset = &imported[0].0;
    let seq_version = &imported[0].1;
    let framemap_asset = &imported[1].0;
    let all_empty_asset = &imported[2].0;
    let no_f00_asset = &imported[3].0;
    let single_asset = &imported[4].0;

    // Existing calls stay unchanged: non-single frame previews without frame_key
    // still require frame_key, and single mode still defaults to f00.
    let required = expect_api_error(
        ws.admin
            .previews_get(&preview_params(seq_asset, PreviewKind::Frame)),
    );
    assert_eq!(required.code, ErrorCode::InvalidRequest);
    assert_eq!(required.details["field"], json!("frame_key"));
    assert_eq!(required.details["reason"], json!("frame_key_required"));
    let single = ws
        .admin
        .previews_get(&preview_params(single_asset, PreviewKind::Frame))
        .expect("single frame default");
    assert_eq!(single.frames[0].frame_key, "f00");
    assert!(!single.frames[0].empty);

    // Without derived output, representative falls back to the default
    // sequence's first non-empty frame (f02), not FrameMap order (f01).
    let seq_manifest = preview_frame_key(&mut ws.admin, seq_asset, FrameSelector::Representative);
    assert_eq!(seq_manifest.frames.len(), 1);
    assert_eq!(seq_manifest.frames[0].frame_key, "f02");
    assert!(!seq_manifest.frames[0].empty);

    // When the default sequence only references empty frames, fall back to the
    // first non-empty FrameMap frame.
    let framemap_manifest =
        preview_frame_key(&mut ws.admin, framemap_asset, FrameSelector::Representative);
    assert_eq!(framemap_manifest.frames[0].frame_key, "f01");
    assert!(!framemap_manifest.frames[0].empty);

    // All frames empty: prefer f00 when present, otherwise the first frame.
    let all_empty = preview_frame_key(
        &mut ws.admin,
        all_empty_asset,
        FrameSelector::Representative,
    );
    assert_eq!(all_empty.frames[0].frame_key, "f00");
    assert!(all_empty.frames[0].empty);
    let no_f00 = preview_frame_key(&mut ws.admin, no_f00_asset, FrameSelector::Representative);
    assert_eq!(no_f00.frames[0].frame_key, "k0");
    assert!(no_f00.frames[0].empty);

    // Single mode keeps selecting f00.
    let single_selected =
        preview_frame_key(&mut ws.admin, single_asset, FrameSelector::Representative);
    assert_eq!(single_selected.frames[0].frame_key, "f00");

    // Derived representative_frame wins over the sequence fallback when it is
    // present, non-empty and part of the FrameMap.
    set_version_stats_manifest(
        &ws.library,
        seq_asset,
        seq_version,
        &json!({"derived": {"representative_frame": "f01"}}).to_string(),
    );
    let derived = preview_frame_key(&mut ws.admin, seq_asset, FrameSelector::Representative);
    assert_eq!(derived.frames[0].frame_key, "f01");
    assert!(!derived.frames[0].empty);

    // Empty, unknown, missing or malformed derived representative frames fall
    // back to the default sequence's first non-empty frame.
    for manifest in [
        json!({"derived": {"representative_frame": "f00"}}).to_string(),
        json!({"derived": {"representative_frame": "f99"}}).to_string(),
        json!({"derived": {"representative_frame": ""}}).to_string(),
        json!({"derived": {}}).to_string(),
        "{not valid json".to_string(),
    ] {
        set_version_stats_manifest(&ws.library, seq_asset, seq_version, &manifest);
        let manifest = preview_frame_key(&mut ws.admin, seq_asset, FrameSelector::Representative);
        assert_eq!(manifest.frames[0].frame_key, "f02", "manifest={manifest:?}");
        assert!(!manifest.frames[0].empty);
    }

    // Mutual exclusion and kind restriction.
    let mut conflict = preview_params(seq_asset, PreviewKind::Frame);
    conflict.frame_key = Some("f01".to_string());
    conflict.frame_selector = Some(FrameSelector::Representative);
    let conflict = expect_api_error(ws.admin.previews_get(&conflict));
    assert_eq!(conflict.code, ErrorCode::InvalidRequest);
    assert_eq!(conflict.details["field"], json!("frame_selector"));
    assert_eq!(conflict.details["reason"], json!("frame_selector_conflict"));

    for kind in [
        PreviewKind::ContactSheet,
        PreviewKind::Filmstrip,
        PreviewKind::SlotOverlay,
    ] {
        let mut params = preview_params(seq_asset, kind);
        params.frame_selector = Some(FrameSelector::Representative);
        let error = expect_api_error(ws.admin.previews_get(&params));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.details["field"], json!("frame_selector"));
        assert_eq!(error.details["reason"], json!("frame_selector_not_allowed"));
    }

    // Existing kind=frame validation still applies after resolution.
    let mut bad_columns = preview_params(seq_asset, PreviewKind::Frame);
    bad_columns.frame_selector = Some(FrameSelector::Representative);
    bad_columns.columns = Some(2);
    let error = expect_api_error(ws.admin.previews_get(&bad_columns));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["field"], json!("columns"));
    assert_eq!(error.details["reason"], json!("columns_not_allowed"));

    // Candidate preview: explicit selector overrides the captured frame_key.
    let mut session = ws.issue_session("selector-candidate");
    let set = session
        .candidates_create(
            &CandidatesCreateParams {
                name: Some("selector".to_string()),
                items: Some(vec![CandidateRefInput {
                    asset_id: seq_asset.to_string(),
                    version_id: Some(seq_version.to_string()),
                    sequence_name: None,
                    frame_key: Some("f01".to_string()),
                }]),
                ..Default::default()
            },
            None,
        )
        .expect("create candidate set");

    let without_selector = session
        .candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: set.candidate_set_id.clone(),
            index: 0,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Checkerboard),
            columns: None,
        })
        .expect("candidate preview captured frame");
    assert_eq!(without_selector.state, CandidateItemState::Valid);
    assert_eq!(without_selector.frame_key.as_deref(), Some("f01"));
    assert_eq!(without_selector.preview.frames[0].frame_key, "f01");

    let with_selector = session
        .candidates_preview(&CandidatesPreviewParams {
            candidate_set_id: set.candidate_set_id.clone(),
            index: 0,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: Some(FrameSelector::Representative),
            background: Some(PreviewBackground::Checkerboard),
            columns: None,
        })
        .expect("candidate preview representative");
    assert_eq!(with_selector.frame_key.as_deref(), Some("f01"));
    assert_eq!(with_selector.preview.frames[0].frame_key, "f02");

    let mut candidate_conflict = CandidatesPreviewParams {
        candidate_set_id: set.candidate_set_id.clone(),
        index: 0,
        kind: PreviewKind::Frame,
        sequence: None,
        frame_key: Some("f02".to_string()),
        frame_selector: Some(FrameSelector::Representative),
        background: Some(PreviewBackground::Checkerboard),
        columns: None,
    };
    let conflict = expect_api_error(session.candidates_preview(&candidate_conflict));
    assert_eq!(conflict.code, ErrorCode::InvalidRequest);
    assert_eq!(conflict.details["field"], json!("frame_selector"));
    assert_eq!(conflict.details["reason"], json!("frame_selector_conflict"));
    candidate_conflict.kind = PreviewKind::ContactSheet;
    candidate_conflict.frame_key = None;
    let error = expect_api_error(session.candidates_preview(&candidate_conflict));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["field"], json!("frame_selector"));
    assert_eq!(error.details["reason"], json!("frame_selector_not_allowed"));

    ws.stop();
}
