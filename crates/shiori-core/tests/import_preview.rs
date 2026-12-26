use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::{
    AddImportRootParams, ApiClient, AssetGetRequest, AssetsGetParams, CapabilityTier, ClientError,
    ContentReadParams, ErrorCode, FrameStructureMode, FrameStructureSpec, GetJobParams,
    ImportCommitParams, ImportManifest, ImportPlanParams, ImportPreviewOptions, IssueSessionParams,
    IssueSessionResult, JobResult, JobStatus, PreviewBackground, PreviewKind, PreviewReadParams,
    PreviewsGetParams, PrincipalKind, PrincipalRef, SequenceSpec,
};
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
    fn spawn_env(library: &Path, runtime: &Path, log: &Path, envs: &[(&str, &str)]) -> Self {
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
        Self {
            child: command.spawn().expect("spawn shiori-core"),
            runtime: runtime.to_path_buf(),
            log: log.to_path_buf(),
            finished: false,
        }
    }

    fn start_env(
        library: &Path,
        runtime: &Path,
        log: &Path,
        envs: &[(&str, &str)],
    ) -> (Self, ApiClient) {
        let mut proc = Self::spawn_env(library, runtime, log, envs);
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
                panic!("core did not become ready in time");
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

fn expect_api_error<T: std::fmt::Debug>(result: Result<T, ClientError>) -> shiori_api::ApiError {
    match result {
        Ok(value) => panic!("expected API error, got {value:?}"),
        Err(ClientError::Api(error)) => error,
        Err(other) => panic!("expected API error, got {other:?}"),
    }
}

fn make_workspace() -> (TempDir, PathBuf, PathBuf, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let samples_root = tmp.path().join("samples");
    samples::write_sample_tree(&samples_root).expect("write samples");
    (tmp, library, runtime, log, samples_root)
}

fn issue_session(admin: &mut ApiClient, subject: &str, tier: CapabilityTier) -> IssueSessionResult {
    let params = IssueSessionParams {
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
    };
    admin.admin_session_issue(&params).expect("issue session")
}

fn wait_job(admin: &mut ApiClient, job_id: &str) -> shiori_api::JobView {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let job = admin
            .jobs_get(&GetJobParams {
                job_id: job_id.to_string(),
            })
            .expect("jobs.get");
        if job.status.is_terminal() {
            return job;
        }
        assert!(Instant::now() < deadline, "job did not finish: {job:?}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn write_solid_png(path: &Path, width: u32, height: u32, pixel: [u8; 4]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
    for chunk in rgba.as_chunks_mut::<4>().0 {
        *chunk = pixel;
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

fn decode_png_rgba(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let decoder = png::Decoder::new(bytes);
    let mut reader = decoder.read_info().expect("png header");
    let mut buffer = vec![0u8; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buffer).expect("png frame");
    assert_eq!(info.color_type, png::ColorType::Rgba);
    assert_eq!(info.bit_depth, png::BitDepth::Eight);
    (
        info.width,
        info.height,
        buffer[..info.buffer_size()].to_vec(),
    )
}

fn pixel_at(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let index = ((y as usize) * (width as usize) + x as usize) * 4;
    [
        rgba[index],
        rgba[index + 1],
        rgba[index + 2],
        rgba[index + 3],
    ]
}

#[test]
fn import_plan_commit_and_previews_end_to_end() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);

    let manifest = samples::sample_manifest();
    let plan_params = ImportPlanParams {
        root_id: Some(root_id.clone()),
        manifest: manifest.clone(),
        upload_id: None,
        preview_options: None,
    };
    let plan = admin
        .assets_import_plan(&plan_params, Some("plan-key-1"))
        .expect("plan");
    assert_eq!(plan.items.len(), 4);
    assert_eq!(plan.success_count, 4);
    assert_eq!(plan.failure_count, 0);
    assert_eq!(plan.status, shiori_api::BatchStatus::Succeeded);
    // A: slot_overlay + filmstrip; B: slot_overlay + filmstrip; C same; D frame.
    let a = plan.items[0].draft.as_ref().expect("A draft");
    let b = plan.items[1].draft.as_ref().expect("B draft");
    let c = plan.items[2].draft.as_ref().expect("C draft");
    let d = plan.items[3].draft.as_ref().expect("D draft");
    assert_eq!(a.asset_class, shiori_api::AssetClass::FrameSequence);
    assert_eq!(a.draft_previews.len(), 2);
    assert_eq!(a.draft_previews[0].kind, PreviewKind::SlotOverlay);
    assert_eq!(a.draft_previews[0].frames.len(), 8);
    assert_eq!(a.draft_previews[1].kind, PreviewKind::Filmstrip);
    assert_eq!(a.draft_previews[1].frames.len(), 7);
    assert_eq!(b.draft_previews[1].frames.len(), 8);
    assert_eq!(b.draft_previews[1].frames[7].frame_key, "f07");
    assert!(b.draft_previews[1].frames[7].empty);
    assert!(c.sequences[0].loop_play);
    assert_eq!(d.asset_class, shiori_api::AssetClass::StaticImage);
    assert_eq!(d.draft_previews.len(), 1);
    assert_eq!(d.draft_previews[0].kind, PreviewKind::Frame);
    assert_eq!(d.draft_previews[0].width, 80);
    assert_eq!(d.draft_previews[0].height, 96);
    assert_eq!(
        d.draft_previews[0].frames[0].pixel_sha256,
        "4f9a7f218c8cf9979b1f53add76f85ab58fd7ac6cdd0a6037db706c75f74eadf"
    );
    assert_eq!(
        a.draft_previews[0].frames[4].pixel_sha256,
        "43e5e70944294fa15078c266290be095d22b8a38ce38d730f341f35ceebf660c"
    );
    assert!(
        a.draft_previews[0].frames[0]
            .fingerprint
            .starts_with("fp1_")
    );

    // Idempotent plan replay returns the same draft id.
    let replay = admin
        .assets_import_plan(&plan_params, Some("plan-key-1"))
        .expect("plan replay");
    assert_eq!(replay.draft_id, plan.draft_id);
    // Same key different params conflicts.
    let mut other_manifest = ImportManifest {
        items: manifest.items.clone(),
    };
    other_manifest.items.truncate(1);
    let conflict = expect_api_error(admin.assets_import_plan(
        &ImportPlanParams {
            root_id: Some(root_id.clone()),
            manifest: other_manifest,
            upload_id: None,
            preview_options: None,
        },
        Some("plan-key-1"),
    ));
    assert_eq!(conflict.code, ErrorCode::Conflict);

    // Read draft preview PNGs.
    let draft_preview = &a.draft_previews[0];
    let read = admin
        .previews_read(&PreviewReadParams {
            preview_id: draft_preview.preview_id.clone(),
            max_size: None,
        })
        .expect("read draft preview");
    assert_eq!(read.mime, "image/png");
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&read.data_base64)
        .unwrap();
    assert_eq!(read.byte_length as usize, bytes.len());
    assert_eq!(
        read.image_sha256,
        shiori_core::process::auth::sha256_hex(&bytes)
    );
    let (width, height, rgba) = decode_png_rgba(&bytes);
    assert_eq!((width, height), (draft_preview.width, draft_preview.height));
    // Label area above preview_rect must not be touched by source pixels; the
    // preview_rect interior equals raw source pixel composition on background.
    for frame in &draft_preview.frames {
        let p = pixel_at(&rgba, width, frame.preview_rect.x, frame.preview_rect.y);
        assert_eq!(p[3], 255);
        assert!(frame.preview_rect.y >= draft_preview.frames[0].preview_rect.y);
        // Label region lies strictly above preview_rect within its cell.
        assert!(frame.preview_rect.y >= 16 + 8);
    }
    // Draft preview becomes unavailable after commit.
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id.clone(),
            },
            Some("commit-key-1"),
        )
        .expect("commit");
    assert_eq!(commit.draft_id, plan.draft_id);
    assert_eq!(commit.status, JobStatus::Queued);
    let commit_replay = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id.clone(),
            },
            Some("commit-key-1"),
        )
        .expect("commit replay");
    assert_eq!(commit_replay.job_id, commit.job_id);
    let conflict2 = expect_api_error(admin.assets_import_commit(
        &ImportCommitParams {
            draft_id: plan.draft_id.clone(),
        },
        Some("commit-key-2"),
    ));
    assert_eq!(conflict2.code, ErrorCode::Conflict);
    assert_eq!(
        conflict2.details.get("reason").and_then(Value::as_str),
        Some("draft_already_committed")
    );
    let draft_gone = expect_api_error(admin.previews_read(&PreviewReadParams {
        preview_id: draft_preview.preview_id.clone(),
        max_size: None,
    }));
    assert_eq!(draft_gone.code, ErrorCode::NotFound);

    let job = wait_job(&mut admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded);
    assert_eq!(job.progress.completed, 4);
    assert_eq!(job.progress.total, 4);
    assert!(job.owner.session_id.is_none());
    assert!(job.library_visible);
    let JobResult::ImportCommit(job_result) = job.result.expect("job result") else {
        panic!("expected import_commit job result");
    };
    assert_eq!(job_result.success_count, 4);
    assert_eq!(job_result.failure_count, 0);
    assert_eq!(job_result.items.len(), 4);
    let asset_ids: Vec<String> = job_result
        .items
        .iter()
        .map(|item| item.asset_id.clone().expect("asset id"))
        .collect();

    // Read assets back.
    let assets = admin
        .assets_get(&AssetsGetParams {
            items: asset_ids
                .iter()
                .map(|asset_id| AssetGetRequest {
                    asset_id: asset_id.clone(),
                    version_id: None,
                })
                .collect(),
            include_suggestions: None,
        })
        .expect("assets get");
    assert_eq!(assets.success_count, 4);
    let a_view = assets.items[0].asset.as_ref().unwrap();
    assert_eq!(
        a_view.version.technical_facts.sha256,
        "04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d"
    );
    assert_eq!(
        a_view.version.technical_facts.transparent_pixel_count,
        30402
    );
    assert!(
        a_view
            .version
            .frame_map
            .frames
            .iter()
            .any(|frame| frame.key == "f07" && frame.empty)
    );
    assert_eq!(a_view.metadata_revision, 1);
    assert_eq!(a_view.metadata.history.len(), 1);
    assert_eq!(
        a_view.metadata.field_sources.get("title").unwrap().kind,
        shiori_api::FieldSourceKind::Import
    );
    assert_eq!(
        a_view.version.frame_map.frames[4].rect,
        shiori_api::Rect {
            x: 0,
            y: 64,
            width: 64,
            height: 64
        }
    );
    assert_eq!(
        a_view.version.frame_map.frames[7].rect,
        shiori_api::Rect {
            x: 192,
            y: 64,
            width: 64,
            height: 64
        }
    );
    let d_view = assets.items[3].asset.as_ref().unwrap();
    assert_eq!(d_view.asset_class, shiori_api::AssetClass::StaticImage);
    assert_eq!(d_view.version.technical_facts.transparent_pixel_count, 0);
    assert!(d_view.version.technical_facts.is_fully_opaque);
    assert!(d_view.version.sequences.is_empty());

    // Content read matches source blob.
    let content = admin
        .content_read(&ContentReadParams {
            ordinal: None,
            asset_id: asset_ids[0].clone(),
            version_id: None,
            file_role: None,
            offset: None,
            max_bytes: None,
        })
        .expect("content read");
    assert_eq!(
        content.sha256,
        "04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d"
    );
    let raw = base64::engine::general_purpose::STANDARD
        .decode(content.data_base64)
        .unwrap();
    assert_eq!(shiori_core::process::auth::sha256_hex(&raw), content.sha256);

    // Preview filmstrip for A and B differ despite shared Blob.
    let a_version = a_view.current_version_id.clone();
    let b_view = assets.items[1].asset.as_ref().unwrap();
    let get_a = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_ids[0].clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("previews.get A filmstrip");
    assert_eq!(get_a.kind, PreviewKind::Filmstrip);
    assert_eq!(get_a.sequence.as_deref(), Some("default"));
    assert_eq!(get_a.frames.len(), 7);
    assert_eq!(get_a.frames[0].time_ms, Some(0.0));
    assert_eq!(get_a.frames[1].time_ms, Some(1000.0 / 12.0));
    assert_eq!(
        get_a.frames[0].pixel_sha256,
        "3751c7e441920b2493577accf18663e50a994901f3e788f43b99644008bb6c52"
    );
    let get_b = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_ids[1].clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("previews.get B filmstrip");
    assert_eq!(get_b.frames.len(), 8);
    assert_ne!(get_a.preview_id, get_b.preview_id);
    assert!(get_b.frames[7].empty);
    assert_eq!(get_b.frames[7].frame_key, "f07");

    // Read preview PNG generated on demand by previews.read (previews.get did
    // not generate it) and verify dimensions and pixel composition.
    let read_a = admin
        .previews_read(&PreviewReadParams {
            preview_id: get_a.preview_id.clone(),
            max_size: None,
        })
        .expect("read A filmstrip");
    let png_a = base64::engine::general_purpose::STANDARD
        .decode(&read_a.data_base64)
        .unwrap();
    let (w, h, _rgba_a) = decode_png_rgba(&png_a);
    assert_eq!((w, h), (get_a.width, get_a.height));
    let _ = (a_version, b_view);
    // Read again hits cache and returns identical bytes.
    let read_a2 = admin
        .previews_read(&PreviewReadParams {
            preview_id: get_a.preview_id.clone(),
            max_size: None,
        })
        .expect("read A filmstrip cached");
    assert_eq!(read_a.image_sha256, read_a2.image_sha256);

    // Frame preview of f04 with source pixel digest.
    let frame = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_ids[0].clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f04".to_string()),
            frame_selector: None,
            background: Some(PreviewBackground::Checkerboard),
            columns: None,
        })
        .expect("frame f04");
    assert_eq!(frame.frames.len(), 1);
    assert_eq!(
        frame.frames[0].pixel_sha256,
        "43e5e70944294fa15078c266290be095d22b8a38ce38d730f341f35ceebf660c"
    );
    assert_eq!(
        frame.frames[0].source_rect,
        shiori_api::Rect {
            x: 0,
            y: 64,
            width: 64,
            height: 64
        }
    );
    let read_frame = admin
        .previews_read(&PreviewReadParams {
            preview_id: frame.preview_id.clone(),
            max_size: None,
        })
        .expect("read f04");
    let frame_png = base64::engine::general_purpose::STANDARD
        .decode(&read_frame.data_base64)
        .unwrap();
    let (_fw, _fh, frame_rgba) = decode_png_rgba(&frame_png);
    // f04 source pixel (0,64) has some alpha; opaque background must be opaque.
    let p = pixel_at(&frame_rgba, frame.width, 8, 24);
    assert_eq!(p[3], 255);

    // Background variants produce distinct preview ids and images.
    let light = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_ids[0].clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f04".to_string()),
            frame_selector: None,
            background: Some(PreviewBackground::Light),
            columns: None,
        })
        .expect("light frame");
    assert_ne!(light.preview_id, frame.preview_id);
    let read_light = admin
        .previews_read(&PreviewReadParams {
            preview_id: light.preview_id.clone(),
            max_size: None,
        })
        .expect("read light");
    assert_ne!(read_light.image_sha256, read_frame.image_sha256);
    let light_bytes = base64::engine::general_purpose::STANDARD
        .decode(&read_light.data_base64)
        .unwrap();
    let (lw, _lh, light_rgba) = decode_png_rgba(&light_bytes);
    let source_a = samples::source_rgba(SampleCode::A);
    let preview_rect = light.frames[0].preview_rect;
    let source_rect = light.frames[0].source_rect;
    for y in 0..source_rect.height {
        for x in 0..source_rect.width {
            let src_index = (((source_rect.y + y) * 256 + source_rect.x + x) * 4) as usize;
            let src = &source_a[src_index..src_index + 4];
            let a = src[3] as u32;
            let inv = 255 - a;
            let expected = [
                ((src[0] as u32 * a + 245 * inv + 127) / 255) as u8,
                ((src[1] as u32 * a + 245 * inv + 127) / 255) as u8,
                ((src[2] as u32 * a + 245 * inv + 127) / 255) as u8,
                255,
            ];
            let actual = pixel_at(&light_rgba, lw, preview_rect.x + x, preview_rect.y + y);
            assert_eq!(actual, expected, "pixel ({x},{y})");
        }
    }

    // Error combinations.
    let bad = expect_api_error(admin.previews_get(&PreviewsGetParams {
        asset_id: asset_ids[0].clone(),
        version_id: None,
        kind: PreviewKind::Frame,
        sequence: Some("default".to_string()),
        frame_key: Some("f00".to_string()),
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(bad.code, ErrorCode::InvalidRequest);
    assert_eq!(
        bad.details.get("reason").and_then(Value::as_str),
        Some("sequence_not_allowed")
    );
    let unknown_frame = expect_api_error(admin.previews_get(&PreviewsGetParams {
        asset_id: asset_ids[0].clone(),
        version_id: None,
        kind: PreviewKind::Frame,
        sequence: None,
        frame_key: Some("f99".to_string()),
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(unknown_frame.code, ErrorCode::NotFound);
    let unknown_sequence = expect_api_error(admin.previews_get(&PreviewsGetParams {
        asset_id: asset_ids[0].clone(),
        version_id: None,
        kind: PreviewKind::Filmstrip,
        sequence: Some("missing".to_string()),
        frame_key: None,
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(unknown_sequence.code, ErrorCode::NotFound);
    let single_filmstrip = expect_api_error(admin.previews_get(&PreviewsGetParams {
        asset_id: asset_ids[3].clone(),
        version_id: None,
        kind: PreviewKind::Filmstrip,
        sequence: None,
        frame_key: None,
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(single_filmstrip.code, ErrorCode::InvalidRequest);
    assert_eq!(
        single_filmstrip
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("sequence_required")
    );

    proc.stop();
}

#[test]
fn import_permissions_draft_isolation_and_validation() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);

    // Session A with full content write can import; session B cannot see draft
    // or previews.
    let session_a = issue_session(&mut admin, "import-a", CapabilityTier::FullContentWrite);
    let session_b = issue_session(&mut admin, "import-b", CapabilityTier::FullContentWrite);
    let read_only = issue_session(&mut admin, "ro", CapabilityTier::ReadOnly);
    let mut a = ApiClient::connect_data(&runtime, &session_a.token).unwrap();
    let mut b = ApiClient::connect_data(&runtime, &session_b.token).unwrap();
    let mut ro = ApiClient::connect_data(&runtime, &read_only.token).unwrap();

    let manifest = ImportManifest {
        items: vec![samples::sample_manifest_item(SampleCode::A)],
    };
    let denied = expect_api_error(ro.assets_import_plan(
        &ImportPlanParams {
            root_id: Some(root_id.clone()),
            manifest: manifest.clone(),
            upload_id: None,
            preview_options: None,
        },
        None,
    ));
    assert_eq!(denied.code, ErrorCode::CapabilityRequired);

    let plan = a
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: manifest.clone(),
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("session plan");
    let dpv = plan.items[0].draft.as_ref().unwrap().draft_previews[0]
        .preview_id
        .clone();
    // Same session can read draft preview; other session and admin cannot.
    a.previews_read(&PreviewReadParams {
        preview_id: dpv.clone(),
        max_size: None,
    })
    .expect("creator reads draft preview");
    let other = expect_api_error(b.previews_read(&PreviewReadParams {
        preview_id: dpv.clone(),
        max_size: None,
    }));
    assert_eq!(other.code, ErrorCode::NotFound);
    let admin_read = expect_api_error(admin.previews_read(&PreviewReadParams {
        preview_id: dpv.clone(),
        max_size: None,
    }));
    assert_eq!(admin_read.code, ErrorCode::NotFound);
    let other_commit = expect_api_error(b.assets_import_commit(
        &ImportCommitParams {
            draft_id: plan.draft_id.clone(),
        },
        None,
    ));
    assert_eq!(other_commit.code, ErrorCode::NotFound);
    let commit = a
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id.clone(),
            },
            None,
        )
        .expect("session commit");
    let job = wait_job(&mut admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded);
    assert_eq!(job.owner.kind, shiori_api::JobOwnerKind::Session);
    assert_eq!(
        job.owner.session_id.as_deref(),
        Some(session_a.session.session_id.as_str())
    );
    assert!(!job.library_visible);
    // Owner sees job; other session does not; admin sees all.
    a.jobs_get(&GetJobParams {
        job_id: commit.job_id.clone(),
    })
    .expect("owner sees job");
    let hidden = expect_api_error(b.jobs_get(&GetJobParams {
        job_id: commit.job_id.clone(),
    }));
    assert_eq!(hidden.code, ErrorCode::NotFound);
    admin
        .jobs_get(&GetJobParams {
            job_id: commit.job_id.clone(),
        })
        .expect("admin sees job");

    // Empty draft (all failed) returns draft_empty on commit.
    let bad_manifest = ImportManifest {
        items: vec![samples::sample_manifest_item(SampleCode::A)], // A grid on D-sized? use missing file instead
    };
    let mut missing_item = bad_manifest.clone();
    missing_item.items[0].source = "missing/nope.png".to_string();
    let failed_plan = a
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: missing_item,
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan with failed item");
    assert_eq!(failed_plan.status, shiori_api::BatchStatus::Failed);
    assert_eq!(
        failed_plan.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    let empty = expect_api_error(a.assets_import_commit(
        &ImportCommitParams {
            draft_id: failed_plan.draft_id.clone(),
        },
        None,
    ));
    assert_eq!(empty.code, ErrorCode::InvalidRequest);
    assert_eq!(
        empty.details.get("reason").and_then(Value::as_str),
        Some("draft_empty")
    );

    // Expired draft returns draft_expired for its owner.
    let exp_plan = a
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: manifest.clone(),
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan for expiry");
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        db.execute(
            "UPDATE import_drafts SET expires_epoch = 1 WHERE draft_id = ?1",
            rusqlite::params![exp_plan.draft_id],
        )
        .unwrap();
    }
    let expired = expect_api_error(
        a.previews_read(&PreviewReadParams {
            preview_id: exp_plan.items[0].draft.as_ref().unwrap().draft_previews[0]
                .preview_id
                .clone(),
            max_size: None,
        }),
    );
    assert_eq!(expired.code, ErrorCode::NotFound);
    assert_eq!(
        expired.details.get("reason").and_then(Value::as_str),
        Some("draft_expired")
    );
    let expired_commit = expect_api_error(a.assets_import_commit(
        &ImportCommitParams {
            draft_id: exp_plan.draft_id,
        },
        None,
    ));
    assert_eq!(expired_commit.code, ErrorCode::NotFound);
    assert_eq!(
        expired_commit.details.get("reason").and_then(Value::as_str),
        Some("draft_expired")
    );

    // Request-level validation.
    let empty_items = expect_api_error(admin.call_value(
        "assets.import.plan",
        json!({"root_id": root_id, "manifest": {"items": []}}),
        None,
    ));
    assert_eq!(empty_items.code, ErrorCode::InvalidRequest);
    assert_eq!(
        empty_items.details.get("reason").and_then(Value::as_str),
        Some("empty_batch")
    );
    let unknown = expect_api_error(admin.call_value(
        "assets.import.plan",
        json!({"root_id": root_id, "manifest": {"items": [{"source": "a/upward_burst.png", "bogus": 1}]}}),
        None,
    ));
    assert_eq!(unknown.code, ErrorCode::InvalidRequest);
    assert_eq!(
        unknown.details.get("reason").and_then(Value::as_str),
        Some("unknown_field")
    );
    let unknown_root = expect_api_error(admin.assets_import_plan(
        &ImportPlanParams {
            root_id: Some(uuid::Uuid::new_v4().to_string()),
            manifest: manifest.clone(),
            upload_id: None,
            preview_options: None,
        },
        None,
    ));
    assert_eq!(unknown_root.code, ErrorCode::NotFound);

    // Per-item safety failures.
    let mut items = Vec::new();
    for source in ["../outside.png", "/etc/passwd", "a/missing.png"] {
        let mut item = samples::sample_manifest_item(SampleCode::A);
        item.source = source.to_string();
        items.push(item);
    }
    let plan_safety = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: ImportManifest { items },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan safety");
    assert_eq!(
        plan_safety.items[0].error.as_ref().unwrap().code,
        ErrorCode::OutOfScope
    );
    assert_eq!(
        plan_safety.items[0]
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("source_outside_root")
    );
    assert_eq!(
        plan_safety.items[1].error.as_ref().unwrap().code,
        ErrorCode::OutOfScope
    );
    assert_eq!(
        plan_safety.items[2].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );

    // Metadata validation is per-item.
    let mut meta_item = samples::sample_manifest_item(SampleCode::D);
    meta_item.metadata = Some(shiori_api::MetadataFields {
        title: Some("x".repeat(300)),
        ..Default::default()
    });
    let plan_meta = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: ImportManifest {
                    items: vec![meta_item],
                },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan metadata");
    assert_eq!(plan_meta.status, shiori_api::BatchStatus::Failed);
    assert_eq!(
        plan_meta.items[0].error.as_ref().unwrap().code,
        ErrorCode::InvalidRequest
    );

    proc.stop();
}

#[test]
fn import_commit_source_changes_partial_jobs_and_root_removal() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let root_a = add_root(&mut admin, &samples_root);
    let duplicate = expect_api_error(admin.admin_import_root_add(
        &AddImportRootParams {
            path: samples_root.to_string_lossy().into_owned(),
            label: None,
        },
        None,
    ));
    assert_eq!(duplicate.code, ErrorCode::Conflict);

    // Plan A and D, then alter A, delete D? Test partial change.
    let manifest = ImportManifest {
        items: vec![
            samples::sample_manifest_item(SampleCode::A),
            samples::sample_manifest_item(SampleCode::D),
        ],
    };
    let plan_a = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_a.clone()),
                manifest: manifest.clone(),
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan a");
    // Modify A source bytes after plan -> commit conflict; D succeeds.
    let a_path = samples_root.join("a/upward_burst.png");
    let mut bytes = fs::read(&a_path).unwrap();
    bytes.push(0);
    fs::write(&a_path, bytes).unwrap();
    let commit_a = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan_a.draft_id.clone(),
            },
            None,
        )
        .expect("commit partial");
    let job_a = wait_job(&mut admin, &commit_a.job_id);
    assert_eq!(job_a.status, JobStatus::Partial);
    assert_eq!(job_a.progress.completed, 2);
    let JobResult::ImportCommit(result) = job_a.result.clone().unwrap() else {
        panic!("expected import_commit job result");
    };
    assert_eq!(result.success_count, 1);
    assert_eq!(result.failure_count, 1);
    assert!(!result.items[0].ok);
    assert_eq!(
        result.items[0].error.as_ref().unwrap().code,
        ErrorCode::Conflict
    );
    assert_eq!(
        result.items[0]
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("source_changed")
    );
    assert!(
        result.items[0]
            .error
            .as_ref()
            .unwrap()
            .details
            .contains_key("actual_sha256")
    );
    assert!(result.items[1].ok);

    // Restore A; plan again with two items, remove root before commit -> all
    // items out_of_scope root_not_authorized.
    fs::write(a_path, samples::atlas_png().unwrap()).unwrap();
    let plan_removed = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_a.clone()),
                manifest,
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan before root removal");
    admin
        .admin_import_root_remove(
            &shiori_api::RemoveImportRootParams {
                root_id: root_a.clone(),
            },
            None,
        )
        .expect("remove root");
    let commit_removed = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan_removed.draft_id.clone(),
            },
            None,
        )
        .expect("commit after root removed");
    let job_removed = wait_job(&mut admin, &commit_removed.job_id);
    assert_eq!(job_removed.status, JobStatus::Failed);
    let JobResult::ImportCommit(result) = job_removed.result.clone().unwrap() else {
        panic!("expected import_commit job result");
    };
    assert_eq!(result.success_count, 0);
    assert_eq!(result.failure_count, 2);
    for item in result.items {
        assert_eq!(item.error.as_ref().unwrap().code, ErrorCode::OutOfScope);
        assert_eq!(
            item.error
                .as_ref()
                .unwrap()
                .details
                .get("reason")
                .and_then(Value::as_str),
            Some("root_not_authorized")
        );
    }

    // File disappears: not_found.
    let root2 = add_root(&mut admin, &samples_root);
    let mut one = samples::sample_manifest();
    one.items.truncate(1);
    let plan_missing = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root2.clone()),
                manifest: one,
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan for deletion");
    fs::remove_file(samples_root.join("a/upward_burst.png")).unwrap();
    let commit_missing = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan_missing.draft_id,
            },
            None,
        )
        .expect("commit deleted source");
    let job_missing = wait_job(&mut admin, &commit_missing.job_id);
    assert_eq!(job_missing.status, JobStatus::Failed);
    let JobResult::ImportCommit(result) = job_missing.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    assert_eq!(
        result.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );

    proc.stop();
}

#[test]
fn preview_draft_replay_and_derived_pause_resume() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);
    let manifest = samples::sample_manifest();
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest,
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan");
    let dpv = plan.items[0].draft.as_ref().unwrap().draft_previews[0]
        .preview_id
        .clone();
    // Clear derived directory; draft preview rebuilds from plan + source.
    let derived_dir = library.join("derived");
    fs::remove_dir_all(&derived_dir).unwrap();
    admin
        .previews_read(&PreviewReadParams {
            preview_id: dpv.clone(),
            max_size: None,
        })
        .expect("rebuild draft preview after clearing derived");

    // Pause derived, commit, check job succeeds but committed preview cache
    // not generated; previews.read on a manifest-only preview yields conflict.
    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit while paused");
    let job = wait_job(&mut admin, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    let asset_id = result.items[0].asset_id.clone().unwrap();
    let get = admin
        .previews_get(&PreviewsGetParams {
            asset_id,
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("previews.get while paused");
    let paused_read = expect_api_error(admin.previews_read(&PreviewReadParams {
        preview_id: get.preview_id.clone(),
        max_size: None,
    }));
    assert_eq!(paused_read.code, ErrorCode::Conflict);
    assert_eq!(
        paused_read.details.get("reason").and_then(Value::as_str),
        Some("derived_paused")
    );
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(count >= 1);
    }
    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let pending: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        if pending == 0 {
            break;
        }
        assert!(Instant::now() < deadline, "outbox did not drain");
        std::thread::sleep(Duration::from_millis(30));
    }
    let read = admin
        .previews_read(&PreviewReadParams {
            preview_id: get.preview_id.clone(),
            max_size: None,
        })
        .expect("read after resume");
    assert_eq!(read.preview.preview_id, get.preview_id);
    assert!(!read.data_base64.is_empty());
    // Background preview output exists in derived dir; clear derived and rebuild
    // identical manifest/png.
    let first_bytes = base64::engine::general_purpose::STANDARD
        .decode(&read.data_base64)
        .unwrap();
    fs::remove_dir_all(library.join("derived")).unwrap();
    let rebuilt = admin
        .previews_read(&PreviewReadParams {
            preview_id: get.preview_id.clone(),
            max_size: None,
        })
        .expect("rebuild committed preview");
    let second_bytes = base64::engine::general_purpose::STANDARD
        .decode(&rebuilt.data_base64)
        .unwrap();
    assert_eq!(first_bytes, second_bytes);
    assert_eq!(read.preview, rebuilt.preview);

    proc.stop();
}

#[test]
fn pluggable_processor_switch_and_unavailable() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    // First run with default processor.
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);
    let manifest = ImportManifest {
        items: vec![samples::sample_manifest_item(SampleCode::A)],
    };
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: manifest.clone(),
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan default");
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit default");
    let job = wait_job(&mut admin, &commit.job_id);
    let asset_id = match job.result.unwrap() {
        JobResult::ImportCommit(result) => result.items[0].asset_id.clone().unwrap(),
        other => panic!("unexpected job result: {other:?}"),
    };
    let default_manifest = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("default preview");
    assert_eq!(default_manifest.processor.id, "shiori-frame-preview");
    let default_read = admin
        .previews_read(&PreviewReadParams {
            preview_id: default_manifest.preview_id.clone(),
            max_size: None,
        })
        .expect("read default");
    proc.stop();

    // Second run with lossless-crop test processor selected.
    let (proc2, mut admin2) = CoreProc::start_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_PREVIEW_PROCESSORS", "lossless-crop"),
        ],
    );
    let alt_manifest = admin2
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("alt preview");
    assert_eq!(alt_manifest.processor.id, "lossless-crop-preview");
    assert_ne!(alt_manifest.preview_id, default_manifest.preview_id);
    assert_eq!(alt_manifest.frames.len(), default_manifest.frames.len());
    for (left, right) in alt_manifest
        .frames
        .iter()
        .zip(default_manifest.frames.iter())
    {
        assert_eq!(left.frame_key, right.frame_key);
        assert_eq!(left.source_rect, right.source_rect);
        assert_eq!(left.preview_rect, right.preview_rect);
        assert_eq!(left.fingerprint, right.fingerprint);
        assert_eq!(left.pixel_sha256, right.pixel_sha256);
    }
    let alt_read = admin2
        .previews_read(&PreviewReadParams {
            preview_id: alt_manifest.preview_id.clone(),
            max_size: None,
        })
        .expect("read alt");
    let alt_png = base64::engine::general_purpose::STANDARD
        .decode(&alt_read.data_base64)
        .unwrap();
    let default_png = base64::engine::general_purpose::STANDARD
        .decode(&default_read.data_base64)
        .unwrap();
    let _ = &default_png;
    let (_w, _h, alt_rgba) = decode_png_rgba(&alt_png);
    let (_w2, _h2, default_rgba) = decode_png_rgba(&default_png);
    assert_eq!(alt_rgba, default_rgba);
    // Both cache entries are distinct and recorded with their processor ids.
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM derived_outputs WHERE output_kind = 'preview' AND version_id IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(count >= 2);
        let alt_proc: String = db
            .query_row(
                "SELECT processor_id FROM derived_outputs WHERE cache_key = ?1",
                rusqlite::params![alt_manifest.preview_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(alt_proc, "lossless-crop-preview");
    }
    proc2.stop();

    // Third run back on default can still read the old default cache.
    let (proc3, mut admin3) = CoreProc::start(&library, &runtime, &log);
    let old_read = admin3
        .previews_read(&PreviewReadParams {
            preview_id: default_manifest.preview_id.clone(),
            max_size: None,
        })
        .expect("old default cache");
    assert_eq!(old_read.preview.processor.id, "shiori-frame-preview");
    proc3.stop();

    // Disabled default processor returns clear unsupported error.
    let (proc4, mut admin4) = CoreProc::start_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_DISABLE_DEFAULT_PROCESSOR", "1"),
        ],
    );
    let unavailable = expect_api_error(admin4.previews_get(&PreviewsGetParams {
        asset_id,
        version_id: None,
        kind: PreviewKind::Filmstrip,
        sequence: None,
        frame_key: None,
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(unavailable.code, ErrorCode::UnsupportedType);
    assert_eq!(
        unavailable.details.get("reason").and_then(Value::as_str),
        Some("processor_unavailable")
    );
    proc4.stop();
}

#[test]
fn import_plan_frame_structure_and_metadata_validation() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);

    let plan_items = |admin: &mut ApiClient, items: Vec<shiori_api::ImportManifestItem>| {
        admin
            .assets_import_plan(
                &ImportPlanParams {
                    root_id: Some(root_id.clone()),
                    manifest: ImportManifest { items },
                    upload_id: None,
                    preview_options: None,
                },
                None,
            )
            .expect("plan")
    };

    // Out-of-bounds on a 64x64 source: f01 is the first offending slot.
    let mut item = samples::sample_manifest_item(SampleCode::A);
    item.source = "d/upward_burst.png".to_string();
    let result = plan_items(&mut admin, vec![item]);
    let error = result.items[0].error.as_ref().unwrap();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("grid_out_of_bounds")
    );
    assert_eq!(
        error.details.get("slot_index").and_then(Value::as_u64),
        Some(1)
    );
    assert_eq!(
        error.details.get("frame_key").and_then(Value::as_str),
        Some("f01")
    );
    assert_eq!(error.details.get("column").and_then(Value::as_u64), Some(1));
    assert_eq!(error.details.get("row").and_then(Value::as_u64), Some(0));
    assert_eq!(
        error.details.get("source_width").and_then(Value::as_u64),
        Some(64)
    );
    assert_eq!(
        error.details.get("source_height").and_then(Value::as_u64),
        Some(64)
    );

    // Margin warning includes both margins (including zero-valued sides).
    let margin_item = shiori_api::ImportManifestItem {
        source: "d/upward_burst.png".to_string(),
        metadata: None,
        frame_structure: Some(shiori_api::FrameStructureSpec {
            mode: shiori_api::FrameStructureMode::Grid,
            grid: Some(shiori_api::GridSpec {
                columns: 2,
                rows: 1,
                origin: [0, 0],
                cell: [30, 30],
                gap: [0, 0],
                order: shiori_api::FrameOrder::RowMajor,
            }),
            empty_keys: None,
            frames: None,
            sequences: Some(vec![shiori_api::SequenceSpec {
                name: "default".to_string(),
                frames: vec!["f00".to_string()],
                fps: Some(10.0),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            }]),
        }),
        files: None,
        placement: None,
    };
    let result = plan_items(&mut admin, vec![margin_item]);
    assert!(result.items[0].ok, "{:?}", result.items[0].error);
    let warning = result.items[0]
        .warnings
        .iter()
        .find(|warning| warning.code == "grid_margin_unused")
        .expect("margin warning");
    assert_eq!(warning.details.get("right_margin"), Some(&json!(4)));
    assert_eq!(warning.details.get("bottom_margin"), Some(&json!(34)));

    // Column-major swaps row/column geometry.
    let mut column_item = samples::sample_manifest_item(SampleCode::A);
    if let Some(spec) = column_item.frame_structure.as_mut()
        && let Some(grid) = spec.grid.as_mut()
    {
        grid.order = shiori_api::FrameOrder::ColumnMajor;
    }
    let result = plan_items(&mut admin, vec![column_item]);
    assert!(result.items[0].ok, "{:?}", result.items[0].error);
    let draft = result.items[0].draft.as_ref().unwrap();
    let f01 = draft
        .frame_map
        .frames
        .iter()
        .find(|frame| frame.key == "f01")
        .unwrap();
    assert_eq!(
        f01.rect,
        shiori_api::Rect {
            x: 0,
            y: 64,
            width: 64,
            height: 64
        }
    );

    // Empty frame warnings.
    let result = plan_items(
        &mut admin,
        vec![samples::sample_manifest_item(SampleCode::A)],
    );
    assert!(
        result.items[0]
            .warnings
            .iter()
            .any(|warning| warning.code == "empty_slot_not_in_sequence")
    );
    let result = plan_items(
        &mut admin,
        vec![samples::sample_manifest_item(SampleCode::B)],
    );
    assert!(
        result.items[0]
            .warnings
            .iter()
            .any(|warning| warning.code == "sequence_includes_empty_frame")
    );

    // Invalid empty keys, sequences and single extra fields.
    let mut bad = samples::sample_manifest_item(SampleCode::A);
    bad.frame_structure.as_mut().unwrap().empty_keys = Some(vec!["f99".to_string()]);
    let result = plan_items(&mut admin, vec![bad]);
    assert_eq!(
        result.items[0]
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("unknown_frame_key")
    );
    let mut bad = samples::sample_manifest_item(SampleCode::A);
    bad.frame_structure.as_mut().unwrap().empty_keys =
        Some(vec!["f07".to_string(), "f07".to_string()]);
    let result = plan_items(&mut admin, vec![bad]);
    assert_eq!(
        result.items[0]
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("duplicate_empty_key")
    );
    for mut spec in [
        samples::sample_frame_structure(SampleCode::A),
        samples::sample_frame_structure(SampleCode::A),
    ]
    .into_iter()
    {
        spec.sequences.as_mut().unwrap()[0].frames = vec!["f99".to_string()];
        let mut bad = samples::sample_manifest_item(SampleCode::A);
        bad.frame_structure = Some(spec);
        let result = plan_items(&mut admin, vec![bad]);
        assert_eq!(
            result.items[0].error.as_ref().unwrap().code,
            ErrorCode::InvalidRequest
        );
    }
    let mut bad = samples::sample_manifest_item(SampleCode::A);
    bad.frame_structure
        .as_mut()
        .unwrap()
        .sequences
        .as_mut()
        .unwrap()[0]
        .fps = None;
    let result = plan_items(&mut admin, vec![bad]);
    assert_eq!(
        result.items[0].error.as_ref().unwrap().code,
        ErrorCode::InvalidRequest
    );
    let mut bad = samples::sample_manifest_item(SampleCode::A);
    bad.frame_structure
        .as_mut()
        .unwrap()
        .sequences
        .as_mut()
        .unwrap()[0]
        .fps = Some(0.0);
    let result = plan_items(&mut admin, vec![bad]);
    assert_eq!(
        result.items[0].error.as_ref().unwrap().code,
        ErrorCode::InvalidRequest
    );
    let mut bad = samples::sample_manifest_item(SampleCode::A);
    bad.frame_structure
        .as_mut()
        .unwrap()
        .sequences
        .as_mut()
        .unwrap()[0]
        .name = " ".to_string();
    let result = plan_items(&mut admin, vec![bad]);
    assert_eq!(
        result.items[0].error.as_ref().unwrap().code,
        ErrorCode::InvalidRequest
    );
    let mut bad = samples::sample_manifest_item(SampleCode::A);
    let mut seq = bad
        .frame_structure
        .as_ref()
        .unwrap()
        .sequences
        .as_ref()
        .unwrap()[0]
        .clone();
    seq.name = "default".to_string();
    bad.frame_structure
        .as_mut()
        .unwrap()
        .sequences
        .as_mut()
        .unwrap()
        .push(seq);
    let result = plan_items(&mut admin, vec![bad]);
    assert_eq!(
        result.items[0].error.as_ref().unwrap().code,
        ErrorCode::InvalidRequest
    );
    let mut bad = samples::sample_manifest_item(SampleCode::A);
    bad.frame_structure
        .as_mut()
        .unwrap()
        .sequences
        .as_mut()
        .unwrap()[0]
        .frame_durations_ms = Some(vec![100]);
    let result = plan_items(&mut admin, vec![bad]);
    let error = result.items[0].error.as_ref().unwrap();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("timing_conflict")
    );
    let single_cases = [
        shiori_api::FrameStructureSpec {
            mode: shiori_api::FrameStructureMode::Single,
            grid: Some(samples::grid_spec()),
            empty_keys: None,
            sequences: None,
            frames: None,
        },
        shiori_api::FrameStructureSpec {
            mode: shiori_api::FrameStructureMode::Single,
            grid: None,
            empty_keys: Some(vec!["f00".to_string()]),
            sequences: None,
            frames: None,
        },
        shiori_api::FrameStructureSpec {
            mode: shiori_api::FrameStructureMode::Single,
            grid: None,
            empty_keys: None,
            sequences: samples::sample_frame_structure(SampleCode::A).sequences,
            frames: None,
        },
    ];
    for spec in single_cases {
        let mut bad = samples::sample_manifest_item(SampleCode::D);
        bad.frame_structure = Some(spec);
        let result = plan_items(&mut admin, vec![bad]);
        assert_eq!(
            result.items[0].error.as_ref().unwrap().code,
            ErrorCode::InvalidRequest
        );
    }
    for mode in [
        shiori_api::FrameStructureMode::Explicit,
        shiori_api::FrameStructureMode::Files,
    ] {
        let mut bad = samples::sample_manifest_item(SampleCode::D);
        bad.frame_structure = Some(shiori_api::FrameStructureSpec {
            mode,
            grid: None,
            empty_keys: None,
            sequences: None,
            frames: None,
        });
        let result = plan_items(&mut admin, vec![bad]);
        let error = result.items[0].error.as_ref().unwrap();
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(
            error.details.get("reason").and_then(Value::as_str),
            Some("missing_field")
        );
    }

    // Missing loop is rejected as invalid_request (schema-level manifest structure).
    let bad_loop = expect_api_error(admin.call_value(
        "assets.import.plan",
        json!({
            "root_id": root_id,
            "manifest": {"items": [{
                "source": "a/upward_burst.png",
                "frame_structure": {
                    "mode": "grid",
                    "grid": {"columns": 4, "rows": 2, "origin": [0,0], "cell": [64,64], "gap": [0,0], "order": "row_major"},
                    "sequences": [{"name": "default", "frames": ["f00"], "fps": 12.0}]
                }
            }]}
        }),
        None,
    ));
    assert_eq!(bad_loop.code, ErrorCode::InvalidRequest);

    // Metadata validation is per-item and distinguishes unknown/type/length.
    let mut bad_meta = samples::sample_manifest_item(SampleCode::D);
    bad_meta.metadata = Some(shiori_api::MetadataFields::default());
    let raw_unknown = json!({
        "root_id": root_id,
        "manifest": {"items": [{
            "source": "d/upward_burst.png",
            "metadata": {"title": "ok", "sha256": "not-writable"}
        }]}
    });
    let result: ImportPlanResultValue = serde_json::from_value(
        admin
            .call_value("assets.import.plan", raw_unknown, None)
            .expect("plan unknown metadata"),
    )
    .unwrap();
    let item = &result.items[0];
    assert!(!item.ok);
    assert_eq!(item.error.as_ref().unwrap().code, ErrorCode::InvalidRequest);
    assert_eq!(
        item.error
            .as_ref()
            .unwrap()
            .details
            .get("field")
            .and_then(Value::as_str),
        Some("sha256")
    );
    let raw_type = json!({
        "root_id": root_id,
        "manifest": {"items": [{
            "source": "d/upward_burst.png",
            "metadata": {"title": 42}
        }]}
    });
    let value = admin
        .call_value("assets.import.plan", raw_type, None)
        .expect("plan bad metadata type");
    let result: ImportPlanResultValue = serde_json::from_value(value).unwrap();
    assert_eq!(
        result.items[0]
            .error
            .as_ref()
            .unwrap()
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("invalid_type")
    );
    let _ = bad_meta;

    proc.stop();
}

#[derive(serde::Deserialize)]
struct ImportPlanResultValue {
    items: Vec<ImportPlanItemValue>,
}

#[derive(serde::Deserialize)]
struct ImportPlanItemValue {
    ok: bool,
    error: Option<shiori_api::ApiError>,
}

#[test]
fn import_job_fault_blob_staged_then_restart_recovers() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);
    let manifest = ImportManifest {
        items: vec![samples::sample_manifest_item(SampleCode::D)],
    };
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest,
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan");
    proc.stop();

    let (mut proc, mut admin) = CoreProc::start_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "import.after_blob_staged_before_tx",
            ),
        ],
    );
    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit before fault");
    let status = proc
        .wait_exit(Duration::from_secs(8))
        .expect("core aborted");
    assert!(!status.success());
    // Blob is placed but no asset/version authority rows committed.
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let assets: i64 = db
            .query_row("SELECT COUNT(*) FROM assets", [], |row| row.get(0))
            .unwrap();
        assert_eq!(assets, 0);
        let blobs: i64 = db
            .query_row("SELECT COUNT(*) FROM blobs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(blobs, 0);
        let blob_files: i64 = walk_files(&library.join("blobs")).len() as i64;
        assert_eq!(blob_files, 1);
    }

    let (proc2, mut admin2) = CoreProc::start(&library, &runtime, &log);
    let job = wait_job(&mut admin2, &commit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded);
    assert_eq!(job.progress.completed, 1);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    assert_eq!(result.success_count, 1);
    let asset_id = result.items[0].asset_id.clone().unwrap();
    let assets = admin2
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id,
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets get after recovery");
    assert_eq!(assets.success_count, 1);
    let blob_count: i64 = {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let assets: i64 = db
            .query_row("SELECT COUNT(*) FROM assets", [], |row| row.get(0))
            .unwrap();
        let versions: i64 = db
            .query_row("SELECT COUNT(*) FROM asset_versions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(assets, 1);
        assert_eq!(versions, 1);
        db.query_row("SELECT COUNT(*) FROM blobs", [], |row| row.get(0))
            .unwrap()
    };
    assert!(blob_count >= 1);
    proc2.stop();
}

fn walk_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file() {
                files.push(path);
            }
        }
    }
    files
}

#[test]
fn preview_outbox_fault_replay_produces_single_output() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);
    let manifest = ImportManifest {
        items: vec![samples::sample_manifest_item(SampleCode::D)],
    };
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest,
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
    let job = wait_job(&mut admin, &commit.job_id);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    let asset_id = result.items[0].asset_id.clone().unwrap();
    let version_id = result.items[0].version_id.clone().unwrap();
    wait_outbox_drained(&library);
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM derived_outputs WHERE version_id = ?1 AND output_kind = 'preview'",
                rusqlite::params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1, "D single should have one default frame preview");
    }
    proc.stop();

    // Simulate a preview outbox entry whose output write has not been
    // acknowledged: remove the index/file and insert a pending outbox row.
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        db.execute(
            "DELETE FROM derived_outputs WHERE version_id = ?1 AND output_kind = 'preview'",
            rusqlite::params![version_id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO outbox(kind, payload_json, created_at) VALUES ('derived.preview', ?1, ?2)",
            rusqlite::params![
                json!({"asset_id": asset_id, "version_id": version_id}).to_string(),
                shiori_core::storage::time::now_rfc3339()
            ],
        )
        .unwrap();
    }
    let _ = fs::remove_dir_all(library.join("derived"));

    let mut proc = CoreProc::spawn_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "derived.after_output_write_before_ack",
            ),
        ],
    );
    let status = proc
        .wait_exit(Duration::from_secs(8))
        .expect("core aborted");
    assert!(!status.success());
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM derived_outputs WHERE version_id = ?1 AND output_kind = 'preview'",
                rusqlite::params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
        let pending: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pending, 1);
    }

    let (proc2, mut admin2) = CoreProc::start(&library, &runtime, &log);
    wait_outbox_drained(&library);
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let count: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM derived_outputs WHERE version_id = ?1 AND output_kind = 'preview'",
                rusqlite::params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
        let pending: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pending, 0);
    }
    // Preview is ready through the helper and readable.
    let get = admin2
        .previews_get(&PreviewsGetParams {
            asset_id,
            version_id: Some(version_id),
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("previews.get");
    admin2
        .previews_read(&PreviewReadParams {
            preview_id: get.preview_id,
            max_size: None,
        })
        .expect("preview read");
    proc2.stop();
}

fn wait_outbox_drained(library: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let pending: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        if pending == 0 {
            return;
        }
        assert!(Instant::now() < deadline, "outbox did not drain");
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn preview_versions_trash_and_purge_semantics() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);
    let manifest = ImportManifest {
        items: vec![samples::sample_manifest_item(SampleCode::D)],
    };
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest,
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
    let job = wait_job(&mut admin, &commit.job_id);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    let asset_id = result.items[0].asset_id.clone().unwrap();
    let version1 = result.items[0].version_id.clone().unwrap();

    let get1 = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("version1 preview");

    let replaced = admin
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                asset_id: asset_id.clone(),
                expected_version: version1.clone(),
                root_id: Some(root_id),
                source: "d/upward_burst.png".to_string(),
                frame_structure: None,
                dry_run: None,
                files: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace content");
    let version2 = replaced.new_version_id.clone().unwrap();
    assert_ne!(version1, version2);

    // Same frame in a new version gets a new preview id/fingerprint.
    let get2 = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("version2 preview");
    assert_ne!(get1.preview_id, get2.preview_id);
    assert_ne!(get1.frames[0].fingerprint, get2.frames[0].fingerprint);
    assert_eq!(get1.frames[0].pixel_sha256, get2.frames[0].pixel_sha256);
    assert_eq!(get2.version_id, version2);

    // Old version preview remains readable.
    let old = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: Some(version1.clone()),
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("old version preview");
    assert_eq!(old.preview_id, get1.preview_id);
    admin
        .previews_read(&PreviewReadParams {
            preview_id: old.preview_id,
            max_size: None,
        })
        .expect("read old preview");

    // Trashed assets allow explicit preview access.
    admin
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash");
    let trashed = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("trashed preview");
    assert_eq!(trashed.preview_id, get2.preview_id);
    admin
        .previews_read(&PreviewReadParams {
            preview_id: trashed.preview_id,
            max_size: None,
        })
        .expect("read trashed preview");

    // Purged assets are not found for get/read.
    {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        db.execute(
            "UPDATE assets SET lifecycle = 'purged' WHERE asset_id = ?1",
            rusqlite::params![asset_id],
        )
        .unwrap();
    }
    let purged_get = expect_api_error(admin.previews_get(&PreviewsGetParams {
        asset_id: asset_id.clone(),
        version_id: None,
        kind: PreviewKind::Frame,
        sequence: None,
        frame_key: None,
        frame_selector: None,
        background: Some(PreviewBackground::Dark),
        columns: None,
    }));
    assert_eq!(purged_get.code, ErrorCode::NotFound);
    let purged_read = expect_api_error(admin.previews_read(&PreviewReadParams {
        preview_id: get2.preview_id,
        max_size: None,
    }));
    assert_eq!(purged_read.code, ErrorCode::NotFound);

    proc.stop();
}

#[test]
fn poison_derived_outbox_does_not_block_later_entries_or_index_rebuild() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);
    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");

    // Import the soon-to-be-poison asset while derived processing is paused.
    let plan_a = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: ImportManifest {
                    items: vec![samples::sample_manifest_item(SampleCode::A)],
                },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan A");
    let commit_a = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan_a.draft_id,
            },
            None,
        )
        .expect("commit A");
    let job_a = wait_job(&mut admin, &commit_a.job_id);
    let JobResult::ImportCommit(result_a) = job_a.result.expect("job A result") else {
        panic!("expected import_commit job result");
    };
    let a_asset = result_a.items[0].asset_id.clone().unwrap();
    let a_version = result_a.items[0].version_id.clone().unwrap();

    admin
        .call_value(
            "assets.trash",
            json!({"items": [{"asset_id": a_asset}]}),
            None,
        )
        .expect("trash A");
    // Delete A's blob while its preview outbox entry is still pending, making
    // that entry fail deterministically.
    let a_blob_sha: String = {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        db.query_row(
            "SELECT blob_sha256 FROM version_file_refs WHERE version_id = ?1 LIMIT 1",
            rusqlite::params![a_version],
            |row| row.get(0),
        )
        .unwrap()
    };
    let a_blob_path = library
        .join("blobs")
        .join(&a_blob_sha[..2])
        .join(&a_blob_sha[2..4])
        .join(&a_blob_sha);
    fs::remove_file(&a_blob_path).expect("remove poison blob");

    // Import a healthy asset whose outbox entries sit behind the poison entry.
    let plan_d = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest: ImportManifest {
                    items: vec![samples::sample_manifest_item(SampleCode::D)],
                },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan D");
    let commit_d = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan_d.draft_id,
            },
            None,
        )
        .expect("commit D");
    let job_d = wait_job(&mut admin, &commit_d.job_id);
    let JobResult::ImportCommit(result_d) = job_d.result.expect("job D result") else {
        panic!("expected import_commit job result");
    };
    let d_asset = result_d.items[0].asset_id.clone().unwrap();
    let d_version = result_d.items[0].version_id.clone().unwrap();

    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    wait_outbox_drained(&library);

    let db = Connection::open(library.join("catalog.db")).unwrap();
    let (attempts, acknowledged): (i64, Option<String>) = db
        .query_row(
            "SELECT attempts, acknowledged_at FROM outbox
             WHERE kind = 'derived.preview' AND payload_json LIKE ?1",
            rusqlite::params![format!("%{a_version}%")],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("poison outbox row");
    assert!(
        attempts >= 3,
        "poison entry should record attempts before being skipped"
    );
    assert!(
        acknowledged.is_some(),
        "poison entry must be acknowledged instead of blocking the queue"
    );
    let d_preview_count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM derived_outputs
             WHERE version_id = ?1 AND output_kind = 'preview'",
            rusqlite::params![d_version],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(d_preview_count, 1);
    drop(db);

    // The repository index recovers and the healthy asset is searchable.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let db = Connection::open(library.join("catalog.db")).unwrap();
        let indexed: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM search_documents WHERE asset_id = ?1",
                rusqlite::params![d_asset],
                |row| row.get(0),
            )
            .unwrap();
        if indexed == 1 {
            break;
        }
        assert!(Instant::now() < deadline, "search index did not recover");
        std::thread::sleep(Duration::from_millis(25));
    }
    let search = admin
        .call_value(
            "assets.search",
            json!({"query": "向上爆发", "limit": 10}),
            None,
        )
        .expect("search after poison");
    let items = search["items"].as_array().expect("search items");
    assert!(
        items
            .iter()
            .any(|item| item["asset_id"].as_str() == Some(d_asset.as_str()))
    );
    assert!(
        !items
            .iter()
            .any(|item| item["asset_id"].as_str() == Some(a_asset.as_str()))
    );
    proc.stop();
}

#[test]
fn non_default_named_sequence_previews_and_cache_keys() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);

    let mut item = samples::sample_manifest_item(SampleCode::A);
    item.frame_structure = Some(FrameStructureSpec {
        mode: FrameStructureMode::Grid,
        grid: Some(samples::grid_spec()),
        empty_keys: Some(vec![samples::ATLAS_EMPTY_KEY.to_string()]),
        frames: None,
        sequences: Some(vec![
            SequenceSpec {
                name: "default".to_string(),
                frames: samples::atlas_sequence_frames(false),
                fps: Some(samples::ATLAS_FPS),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            },
            SequenceSpec {
                name: "short".to_string(),
                frames: vec!["f04".to_string(), "f05".to_string()],
                fps: Some(24.0),
                frame_durations_ms: None,
                loop_play: true,
                pivot: None,
            },
            SequenceSpec {
                name: "dense".to_string(),
                frames: vec![
                    "f00".to_string(),
                    "f01".to_string(),
                    "f02".to_string(),
                    "f03".to_string(),
                ],
                fps: None,
                frame_durations_ms: Some(vec![50, 75, 125, 200]),
                loop_play: true,
                pivot: None,
            },
        ]),
    });
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest: ImportManifest { items: vec![item] },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("named sequence plan");
    assert_eq!(plan.success_count, 1, "{:?}", plan.items[0].error);
    let job_id = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit")
        .job_id;
    let job = wait_job(&mut admin, &job_id);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    let asset_id = result.items[0].asset_id.clone().unwrap();
    let asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets.get")
        .items[0]
        .asset
        .clone()
        .unwrap();
    let version_id = asset.version.version_id.clone();
    let blob_sha = asset.version.technical_facts.sha256.clone();
    assert_eq!(asset.version.sequences.len(), 3);
    assert_eq!(asset.version.default_sequence.as_deref(), Some("default"));

    let atlas = samples::source_rgba(SampleCode::A);
    let frame_rect = |key: &str| -> shiori_api::Rect {
        let index: u32 = key[1..].parse().expect("frame index");
        shiori_api::Rect {
            x: (index % 4) * 64,
            y: (index / 4) * 64,
            width: 64,
            height: 64,
        }
    };
    let frame_pixels = |key: &str| -> String {
        let rect = frame_rect(key);
        let mut pixels = Vec::with_capacity((rect.width * rect.height * 4) as usize);
        for row in 0..rect.height {
            let start = (((rect.y + row) * samples::ATLAS_WIDTH + rect.x) * 4) as usize;
            let len = (rect.width * 4) as usize;
            pixels.extend_from_slice(&atlas[start..start + len]);
        }
        shiori_core::process::auth::sha256_hex(&pixels)
    };
    let expected_fingerprint = |key: &str,
                                sequence: &str,
                                sequence_frames: &str,
                                timing: &str,
                                loop_text: &str|
     -> String {
        let rect = frame_rect(key);
        let text = format!(
            "shiori-frame-fingerprint-v1\n{blob_sha}\n{version_id}\n{key}\nx={};y={};width={};height={}\n{sequence}\n{sequence_frames}\n{timing}\n{loop_text}",
            rect.x, rect.y, rect.width, rect.height
        );
        format!(
            "fp1_{}",
            shiori_core::process::auth::sha256_hex(text.as_bytes())
        )
    };

    let default_filmstrip = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("default filmstrip");
    assert_eq!(default_filmstrip.sequence.as_deref(), Some("default"));
    assert_eq!(default_filmstrip.frames.len(), 7);
    let default_explicit = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: Some("default".to_string()),
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("explicit default filmstrip");
    assert_eq!(default_explicit.preview_id, default_filmstrip.preview_id);
    assert_eq!(default_explicit.frames, default_filmstrip.frames);

    let short_filmstrip = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: Some("short".to_string()),
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("short filmstrip");
    assert_eq!(short_filmstrip.kind, PreviewKind::Filmstrip);
    assert_eq!(short_filmstrip.sequence.as_deref(), Some("short"));
    assert_ne!(short_filmstrip.preview_id, default_filmstrip.preview_id);
    assert_eq!(short_filmstrip.frames.len(), 2);
    for (position, (key, time)) in [("f04", 0.0), ("f05", 1000.0 / 24.0)]
        .into_iter()
        .enumerate()
    {
        let frame = &short_filmstrip.frames[position];
        assert_eq!(frame.index, position as u32);
        assert_eq!(frame.label, position as u32 + 1);
        assert_eq!(frame.frame_key, key);
        assert_eq!(frame.source_rect, frame_rect(key));
        assert_eq!(frame.time_ms, Some(time));
        assert_eq!(frame.pixel_sha256, frame_pixels(key));
        assert_eq!(
            frame.fingerprint,
            expected_fingerprint(key, "short", "f04,f05", "24.000", "true")
        );
    }
    let short_again = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: Some("short".to_string()),
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("short filmstrip again");
    assert_eq!(short_again.preview_id, short_filmstrip.preview_id);
    assert_eq!(short_again.frames, short_filmstrip.frames);

    let dense_filmstrip = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: Some("dense".to_string()),
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("dense filmstrip");
    assert_eq!(dense_filmstrip.sequence.as_deref(), Some("dense"));
    assert_ne!(dense_filmstrip.preview_id, short_filmstrip.preview_id);
    assert_ne!(dense_filmstrip.preview_id, default_filmstrip.preview_id);
    assert_eq!(dense_filmstrip.frames.len(), 4);
    for (position, (key, time)) in [("f00", 0.0), ("f01", 50.0), ("f02", 125.0), ("f03", 250.0)]
        .into_iter()
        .enumerate()
    {
        let frame = &dense_filmstrip.frames[position];
        assert_eq!(frame.frame_key, key);
        assert_eq!(frame.time_ms, Some(time));
        assert_eq!(frame.pixel_sha256, frame_pixels(key));
        assert_eq!(
            frame.fingerprint,
            expected_fingerprint(key, "dense", "f00,f01,f02,f03", "ms=50,75,125,200", "true")
        );
    }

    // Contact sheet honors the same non-default sequence selection and
    // fingerprints while using a distinct cache key per preview kind.
    let short_contact = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::ContactSheet,
            sequence: Some("short".to_string()),
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: Some(1),
        })
        .expect("short contact sheet");
    assert_eq!(short_contact.kind, PreviewKind::ContactSheet);
    assert_eq!(short_contact.sequence.as_deref(), Some("short"));
    assert_ne!(short_contact.preview_id, short_filmstrip.preview_id);
    assert_eq!(short_contact.frames.len(), 2);
    for (left, right) in short_contact
        .frames
        .iter()
        .zip(short_filmstrip.frames.iter())
    {
        assert_eq!(left.frame_key, right.frame_key);
        assert_eq!(left.time_ms, right.time_ms);
        assert_eq!(left.pixel_sha256, right.pixel_sha256);
        assert_eq!(left.fingerprint, right.fingerprint);
    }
    let default_contact = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::ContactSheet,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: Some(1),
        })
        .expect("default contact sheet");
    let default_contact_explicit = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::ContactSheet,
            sequence: Some("default".to_string()),
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: Some(1),
        })
        .expect("explicit default contact sheet");
    assert_eq!(
        default_contact.preview_id,
        default_contact_explicit.preview_id
    );
    assert_eq!(default_contact.frames.len(), 7);
    assert_ne!(default_contact.preview_id, short_contact.preview_id);

    let short_read = admin
        .previews_read(&PreviewReadParams {
            preview_id: short_filmstrip.preview_id.clone(),
            max_size: None,
        })
        .expect("read short filmstrip");
    assert_eq!(short_read.preview.sequence.as_deref(), Some("short"));
    assert_eq!(short_read.preview.frames, short_filmstrip.frames);
    let short_read_again = admin
        .previews_read(&PreviewReadParams {
            preview_id: short_filmstrip.preview_id.clone(),
            max_size: None,
        })
        .expect("read short filmstrip cached");
    assert_eq!(short_read.image_sha256, short_read_again.image_sha256);

    let frame_preview = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f05".to_string()),
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("frame preview of non-default member");
    assert_eq!(frame_preview.sequence, None);
    assert_eq!(frame_preview.frames.len(), 1);
    assert_eq!(frame_preview.frames[0].frame_key, "f05");
    assert_eq!(frame_preview.frames[0].pixel_sha256, frame_pixels("f05"));

    for kind in [PreviewKind::Filmstrip, PreviewKind::ContactSheet] {
        let missing = expect_api_error(admin.previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind,
            sequence: Some("missing".to_string()),
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        }));
        assert_eq!(missing.code, ErrorCode::NotFound);
    }

    proc.stop();
}

#[test]
fn legacy_preview_manifest_defaults_and_read_compatibility() {
    // Legacy manifests omit newer optional source/geometry/timing fields.
    let legacy_manifest: shiori_api::PreviewManifest = serde_json::from_value(json!({
        "preview_id": "pv_0123456789abcdef0123456789abcdef",
        "kind": "filmstrip",
        "asset_id": "asset-legacy",
        "version_id": "version-legacy",
        "background": "dark",
        "width": 80,
        "height": 96,
        "processor": {"id": "shiori-frame-preview", "version": "1"},
        "frames": [{
            "index": 0,
            "label": 1,
            "frame_key": "f00",
            "empty": false,
            "source_rect": {"x": 0, "y": 0, "width": 64, "height": 64},
            "preview_rect": {"x": 8, "y": 24, "width": 64, "height": 64},
            "fingerprint": "fp1_legacy",
            "pixel_sha256": "legacy"
        }]
    }))
    .expect("legacy manifest must deserialize");
    assert_eq!(legacy_manifest.sequence, None);
    let frame = &legacy_manifest.frames[0];
    assert_eq!(frame.time_ms, None);
    assert_eq!(frame.source_file, None);
    assert_eq!(frame.source_file_ordinal, 0);
    assert_eq!(frame.rotated, None);
    assert_eq!(frame.trim, None);
    assert_eq!(frame.source_size, None);
    assert_eq!(frame.pivot, None);

    let strip_legacy = |raw: &str| -> String {
        let mut value: Value = serde_json::from_str(raw).expect("manifest json");
        if let Some(object) = value.as_object_mut() {
            object.remove("sequence");
        }
        if let Some(frames) = value.get_mut("frames").and_then(Value::as_array_mut) {
            for frame in frames {
                if let Some(object) = frame.as_object_mut() {
                    for key in [
                        "time_ms",
                        "source_file",
                        "source_file_ordinal",
                        "rotated",
                        "trim",
                        "source_size",
                        "pivot",
                    ] {
                        object.remove(key);
                    }
                }
            }
        }
        serde_json::to_string(&value).expect("encode legacy manifest")
    };

    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);
    let manifest = ImportManifest {
        items: vec![samples::sample_manifest_item(SampleCode::A)],
    };
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest,
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan");
    let draft_preview = plan.items[0]
        .draft
        .as_ref()
        .unwrap()
        .draft_previews
        .iter()
        .find(|preview| preview.kind == PreviewKind::Filmstrip)
        .expect("draft filmstrip preview");
    let dpv = draft_preview.preview_id.clone();
    let draft_baseline = admin
        .previews_read(&PreviewReadParams {
            preview_id: dpv.clone(),
            max_size: None,
        })
        .expect("baseline draft preview read");
    {
        let db = Connection::open(library.join("catalog.db")).expect("open catalog");
        let raw: String = db
            .query_row(
                "SELECT manifest_json FROM draft_previews WHERE preview_id = ?1",
                rusqlite::params![dpv],
                |row| row.get(0),
            )
            .expect("draft manifest row");
        let legacy = strip_legacy(&raw);
        db.execute(
            "UPDATE draft_previews SET manifest_json = ?1 WHERE preview_id = ?2",
            rusqlite::params![legacy, dpv],
        )
        .expect("rewrite draft manifest");
    }
    let draft_cache = library.join("derived/previews").join(format!("{dpv}.png"));
    let _ = fs::remove_file(&draft_cache);
    let draft_rebuilt = admin
        .previews_read(&PreviewReadParams {
            preview_id: dpv.clone(),
            max_size: None,
        })
        .expect("legacy draft preview read");
    assert_eq!(draft_rebuilt.image_sha256, draft_baseline.image_sha256);
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(&draft_rebuilt.data_base64)
            .unwrap(),
        base64::engine::general_purpose::STANDARD
            .decode(&draft_baseline.data_base64)
            .unwrap()
    );
    assert_eq!(draft_rebuilt.preview.sequence, None);
    assert_eq!(
        draft_rebuilt
            .preview
            .frames
            .iter()
            .map(|frame| frame.frame_key.as_str())
            .collect::<Vec<_>>(),
        draft_baseline
            .preview
            .frames
            .iter()
            .map(|frame| frame.frame_key.as_str())
            .collect::<Vec<_>>()
    );
    for frame in &draft_rebuilt.preview.frames {
        assert_eq!(frame.time_ms, None);
        assert_eq!(frame.source_file, None);
        assert_eq!(frame.source_file_ordinal, 0);
        assert_eq!(frame.rotated, None);
        assert_eq!(frame.trim, None);
        assert_eq!(frame.source_size, None);
        assert_eq!(frame.pivot, None);
    }

    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit");
    let job = wait_job(&mut admin, &commit.job_id);
    let asset_id = match job.result.unwrap() {
        JobResult::ImportCommit(result) => result.items[0].asset_id.clone().unwrap(),
        other => panic!("unexpected job result: {other:?}"),
    };
    // Contact sheet with a non-default column count is not generated by the
    // background derived preview job, so its manifest index stays untouched.
    let preview = admin
        .previews_get(&PreviewsGetParams {
            asset_id,
            version_id: None,
            kind: PreviewKind::ContactSheet,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: Some(3),
        })
        .expect("contact sheet");
    let committed_baseline = admin
        .previews_read(&PreviewReadParams {
            preview_id: preview.preview_id.clone(),
            max_size: None,
        })
        .expect("baseline committed read");
    {
        let db = Connection::open(library.join("catalog.db")).expect("open catalog");
        let raw: String = db
            .query_row(
                "SELECT manifest_json FROM derived_outputs
                 WHERE cache_key = ?1 AND output_kind = 'preview'",
                rusqlite::params![preview.preview_id],
                |row| row.get(0),
            )
            .expect("committed manifest row");
        let legacy = strip_legacy(&raw);
        db.execute(
            "UPDATE derived_outputs SET manifest_json = ?1
             WHERE cache_key = ?2 AND output_kind = 'preview'",
            rusqlite::params![legacy, preview.preview_id],
        )
        .expect("rewrite committed manifest");
    }
    let committed_cache = library
        .join("derived/previews")
        .join(format!("{}.png", preview.preview_id));
    let _ = fs::remove_file(&committed_cache);
    let committed_rebuilt = admin
        .previews_read(&PreviewReadParams {
            preview_id: preview.preview_id.clone(),
            max_size: None,
        })
        .expect("legacy committed preview read");
    assert_eq!(
        committed_rebuilt.image_sha256,
        committed_baseline.image_sha256
    );
    assert_eq!(committed_rebuilt.preview.sequence, None);
    assert_eq!(
        committed_rebuilt
            .preview
            .frames
            .iter()
            .map(|frame| frame.frame_key.as_str())
            .collect::<Vec<_>>(),
        committed_baseline
            .preview
            .frames
            .iter()
            .map(|frame| frame.frame_key.as_str())
            .collect::<Vec<_>>()
    );
    for frame in &committed_rebuilt.preview.frames {
        assert_eq!(frame.time_ms, None);
        assert_eq!(frame.source_file, None);
        assert_eq!(frame.source_file_ordinal, 0);
        assert_eq!(frame.rotated, None);
        assert_eq!(frame.trim, None);
        assert_eq!(frame.source_size, None);
        assert_eq!(frame.pivot, None);
    }

    proc.stop();
}

#[test]
fn draft_preview_over_budget_is_skipped_without_failing_import_plan() {
    let (tmp, library, runtime, log, _samples_root) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let root = tmp.path().join("large-sheet");
    write_solid_png(&root.join("sheet.png"), 2048, 2048, [40, 80, 120, 255]);
    let root_id = add_root(&mut admin, &root);

    let frames: Vec<String> = (0..256).map(|index| format!("f{index:03}")).collect();
    let item = shiori_api::ImportManifestItem {
        source: "sheet.png".to_string(),
        files: None,
        metadata: None,
        placement: None,
        frame_structure: Some(FrameStructureSpec {
            mode: FrameStructureMode::Grid,
            grid: Some(shiori_api::GridSpec {
                columns: 16,
                rows: 16,
                origin: [0, 0],
                cell: [128, 128],
                gap: [0, 0],
                order: shiori_api::FrameOrder::RowMajor,
            }),
            empty_keys: None,
            frames: None,
            sequences: Some(vec![SequenceSpec {
                name: "default".to_string(),
                frames,
                fps: Some(12.0),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            }]),
        }),
    };

    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest: ImportManifest { items: vec![item] },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("large grid plan");
    assert_eq!(plan.success_count, 1, "{:?}", plan.items[0].error);
    assert_eq!(plan.failure_count, 0);
    let draft = plan.items[0].draft.as_ref().expect("draft");
    assert_eq!(draft.draft_previews.len(), 1);
    assert_eq!(draft.draft_previews[0].kind, PreviewKind::SlotOverlay);
    assert!(
        plan.items[0].warnings.iter().any(|warning| {
            warning.code == "draft_preview_skipped"
                && warning.details.get("kind").and_then(Value::as_str) == Some("filmstrip")
        }),
        "expected filmstrip skip warning: {:?}",
        plan.items[0].warnings
    );
    proc.stop();
}

#[test]
fn import_plan_can_skip_draft_preview_rendering() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let root_id = add_root(&mut admin, &samples_root);
    let item = samples::sample_manifest_item(SampleCode::A);
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest: ImportManifest { items: vec![item] },
                upload_id: None,
                preview_options: Some(ImportPreviewOptions {
                    background: None,
                    columns: None,
                    render_previews: Some(false),
                }),
            },
            None,
        )
        .expect("plan without previews");
    assert_eq!(plan.success_count, 1, "{:?}", plan.items[0].error);
    let draft = plan.items[0].draft.as_ref().expect("draft");
    assert!(
        draft.draft_previews.is_empty(),
        "render_previews=false must skip draft PNG generation"
    );
    let job_id = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit draft without previews")
        .job_id;
    let job = wait_job(&mut admin, &job_id);
    assert_eq!(job.status, JobStatus::Succeeded);
    proc.stop();
}
