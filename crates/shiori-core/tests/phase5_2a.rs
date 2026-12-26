//! Phase 5.2A integration tests: timed media engine, shared sampling plans,
//! timed preview/export/save-as, schema v19 migration/backup and tool
//! degradation.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::timed::{
    StoredMediaFrame, compute_timed_targets, logical_display_dimensions, map_targets_to_frames,
    output_canvas_size, rotate_rgba,
};
use tempfile::TempDir;

const TEST_CLOCK: &str = "2026-12-23T12:00:00Z";
const CLIP_SEED: u8 = 0;
const CLIP_FRAMES: usize = 96;
const CLIP_WIDTH: u32 = 8;
const CLIP_HEIGHT: u32 = 8;
const CLIP_FPS: u32 = 24;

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
    fn start(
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
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            if let Some(status) = proc.child.try_wait().expect("try_wait") {
                proc.finished = true;
                panic!(
                    "core exited early ({status}); log: {}",
                    fs::read_to_string(&proc.log).unwrap_or_default()
                );
            }
            if let Ok(mut client) = ApiClient::connect_admin(&proc.runtime)
                && client.admin_server_info().is_ok()
            {
                return (proc, client);
            }
            if Instant::now() >= deadline {
                panic!(
                    "core did not become ready; log: {}",
                    fs::read_to_string(&proc.log).unwrap_or_default()
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn stop(mut self) {
        if let Ok(mut client) = ApiClient::connect_admin(&self.runtime) {
            let _ = client.admin_shutdown();
        }
        let deadline = Instant::now() + Duration::from_secs(10);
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

struct Workspace {
    _tmp: TempDir,
    library: PathBuf,
    runtime: PathBuf,
    log: PathBuf,
    root: PathBuf,
    envs: Vec<(String, String)>,
    proc: Option<CoreProc>,
    admin: ApiClient,
}

impl Workspace {
    fn start() -> Self {
        Self::start_env(&[])
    }

    fn start_env(extra_envs: &[(&str, &str)]) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let library = tmp.path().join("library");
        let runtime = tmp.path().join("runtime");
        let log = tmp.path().join("core.log");
        let root = tmp.path().join("import-root");
        fs::create_dir_all(&root).expect("import root");
        let mut envs: Vec<(String, String)> = vec![
            ("SHIORI_ALLOW_TEST_FAULTS".to_string(), "1".to_string()),
            (
                "SHIORI_TEST_CLOCK_RFC3339".to_string(),
                TEST_CLOCK.to_string(),
            ),
        ];
        for (key, value) in extra_envs {
            envs.push(((*key).to_string(), (*value).to_string()));
        }
        let borrowed: Vec<(&str, &str)> = envs
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let (proc, admin) = CoreProc::start(&library, &runtime, &log, &borrowed);
        Self {
            _tmp: tmp,
            library,
            runtime,
            log,
            root,
            envs,
            proc: Some(proc),
            admin,
        }
    }

    fn stop(&mut self) {
        if let Some(proc) = self.proc.take() {
            proc.stop();
        }
    }

    fn restart(&mut self) {
        self.stop();
        let borrowed: Vec<(&str, &str)> = self
            .envs
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let (proc, admin) = CoreProc::start(&self.library, &self.runtime, &self.log, &borrowed);
        self.proc = Some(proc);
        self.admin = admin;
    }

    fn write(&self, relative: &str, bytes: &[u8]) {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, bytes).expect("write root file");
    }

    fn add_root(&mut self) -> String {
        let root_path = fs::canonicalize(&self.root)
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| self.root.to_string_lossy().into_owned());
        let existing = self.admin.admin_import_root_list().expect("list roots");
        if let Some(root) = existing
            .roots
            .iter()
            .find(|root| root.path == root_path || root.path == self.root.to_string_lossy())
        {
            return root.root_id.clone();
        }
        self.admin
            .admin_import_root_add(
                &AddImportRootParams {
                    path: self.root.to_string_lossy().into_owned(),
                    label: Some("phase5_2a".to_string()),
                },
                None,
            )
            .expect("add root")
            .root
            .root_id
    }

    fn plan(&mut self, items: Vec<ImportManifestItem>) -> ImportPlanResult {
        let root_id = self.add_root();
        self.admin
            .assets_import_plan(
                &ImportPlanParams {
                    root_id: Some(root_id),
                    upload_id: None,
                    manifest: ImportManifest { items },
                    preview_options: None,
                },
                None,
            )
            .expect("plan")
    }

    fn wait_job(&mut self, job_id: &str) -> JobView {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let job = self
                .admin
                .jobs_get(&GetJobParams {
                    job_id: job_id.to_string(),
                })
                .expect("job");
            if job.status.is_terminal() {
                return job;
            }
            if Instant::now() >= deadline {
                panic!("job {job_id} did not finish: {:?}", job.status);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_job_status(&mut self, job_id: &str, status: JobStatus) -> JobView {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let job = self
                .admin
                .jobs_get(&GetJobParams {
                    job_id: job_id.to_string(),
                })
                .expect("job");
            if job.status == status {
                return job;
            }
            if job.status.is_terminal() {
                panic!("job {job_id} reached {:?} before {status:?}", job.status);
            }
            if Instant::now() >= deadline {
                panic!("job {job_id} did not reach {status:?}: {:?}", job.status);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn commit_plan(&mut self, plan: &ImportPlanResult) -> JobView {
        let commit = self
            .admin
            .assets_import_commit(
                &ImportCommitParams {
                    draft_id: plan.draft_id.clone(),
                },
                None,
            )
            .expect("commit");
        self.wait_job(&commit.job_id)
    }

    fn import_one(&mut self, source: &str) -> (String, String) {
        let plan = self.plan(vec![item(source)]);
        assert_eq!(plan.success_count, 1, "plan: {plan:?}");
        let job = self.commit_plan(&plan);
        assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
        let JobResult::ImportCommit(commit) = job.result.expect("commit result") else {
            panic!("expected import commit");
        };
        let result = commit.items.first().expect("item");
        (
            result.asset_id.clone().expect("asset_id"),
            result.version_id.clone().expect("version_id"),
        )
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
            .expect("assets get")
            .items
            .into_iter()
            .next()
            .expect("item")
            .asset
            .expect("asset")
    }
}

fn item(source: &str) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files: None,
        metadata: None,
        placement: None,
        frame_structure: None,
    }
}

fn expect_api_error<T: std::fmt::Debug>(result: Result<T, ClientError>) -> ApiError {
    match result {
        Ok(value) => panic!("expected API error, got {value:?}"),
        Err(ClientError::Api(error)) => error,
        Err(other) => panic!("expected API error, got {other:?}"),
    }
}

fn which(name: &str) -> bool {
    let file_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).any(|dir| dir.join(&file_name).is_file()))
        .unwrap_or(false)
}

fn ffmpeg_tools_available() -> bool {
    which("ffmpeg") && which("ffprobe")
}

fn require_ffmpeg_or_skip(context: &str) -> bool {
    if ffmpeg_tools_available() {
        return true;
    }
    if std::env::var("SHIORI_REQUIRE_FFMPEG_TESTS").ok().as_deref() == Some("1") {
        panic!("SHIORI_REQUIRE_FFMPEG_TESTS=1 but ffmpeg/ffprobe are unavailable: {context}");
    }
    eprintln!("SHIORI_TEST_SKIP reason=ffmpeg_tools_unavailable context={context}");
    false
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let dst_path = dst.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir_recursive(&entry.path(), &dst_path);
        } else {
            fs::copy(entry.path(), dst_path).unwrap();
        }
    }
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    if a == 0 { 1 } else { a }
}

fn frame_color(index: u32, seed: u8) -> [u8; 4] {
    let seed = u32::from(seed);
    [
        ((index * 2 + seed) % 256) as u8,
        ((index * 3 + seed * 7) % 256) as u8,
        ((index * 5 + seed * 11) % 256) as u8,
        255,
    ]
}

fn solid_rgba(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity((width * height * 4) as usize);
    for _ in 0..(width * height) {
        out.extend_from_slice(&color);
    }
    out
}

fn expected_pixel_sha(width: u32, height: u32, decode_index: u32, seed: u8) -> String {
    let rgba = solid_rgba(width, height, frame_color(decode_index, seed));
    shiori_core::process::auth::sha256_hex(&rgba)
}

fn expected_pts_ms(index: u32, fps: u32) -> i64 {
    ((f64::from(index) * 1000.0) / f64::from(fps)).round() as i64
}

fn expected_decode_index(target_ms: f64, frame_count: usize) -> u32 {
    let mut selected = 0u32;
    for index in 0..frame_count as u32 {
        if (expected_pts_ms(index, CLIP_FPS) as f64) <= target_ms + 1e-9 {
            selected = index;
        } else {
            break;
        }
    }
    selected
}

fn generate_clip(path: &Path, frames: usize, seed: u8) {
    let raw_path = path.with_extension("raw");
    let mut raw = Vec::with_capacity(frames * (CLIP_WIDTH * CLIP_HEIGHT * 4) as usize);
    for index in 0..frames {
        raw.extend_from_slice(&solid_rgba(
            CLIP_WIDTH,
            CLIP_HEIGHT,
            frame_color(index as u32, seed),
        ));
    }
    fs::write(&raw_path, &raw).expect("write raw video");
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            &format!("{CLIP_WIDTH}x{CLIP_HEIGHT}"),
            "-r",
            &CLIP_FPS.to_string(),
            "-i",
        ])
        .arg(&raw_path)
        .args(["-c:v", "ffv1", "-pix_fmt", "rgba"])
        .arg(path)
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg failed to encode synthetic clip");
    let _ = fs::remove_file(&raw_path);
}

fn generate_audio_wav(path: &Path) {
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=8000:duration=0.5",
            "-c:a",
            "pcm_s16le",
        ])
        .arg(path)
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg failed to encode synthetic wav");
}

fn timed_spec(start_ms: u64, end_ms: u64, rate: Rational) -> TimedSamplingSpec {
    TimedSamplingSpec {
        track_id: None,
        start_ms,
        end_ms,
        sample_rate_hz: rate,
        playback_fps: None,
    }
}

fn expected_target_ms(index: u32, rate: Rational) -> Rational {
    let num = 3200u64 * rate.num + u64::from(index) * 1000 * rate.den;
    let den = rate.num;
    let divisor = gcd(num, den);
    Rational {
        num: num / divisor,
        den: den / divisor,
    }
}

// ---------------------------------------------------------------------------
// Pure sampling plan / mapping / geometry
// ---------------------------------------------------------------------------

fn sample_track(time_base: Rational, start_pts: i64, width: u32, height: u32) -> TimedTrackView {
    TimedTrackView {
        track_id: "v0".to_string(),
        stream_index: 0,
        kind: TimedTrackKind::Video,
        codec: "ffv1".to_string(),
        codec_tag: None,
        time_base,
        start_pts,
        duration_pts: None,
        duration_ms: None,
        frame_rate: Some(Rational::new(24, 1)),
        width: Some(width),
        height: Some(height),
        sar: None,
        rotation: Some(0),
        display_width: Some(width),
        display_height: Some(height),
        language: None,
        metadata: json!({}),
    }
}

fn sample_frame(
    track_id: &str,
    decode_index: u32,
    pts: i64,
    width: u32,
    height: u32,
) -> StoredMediaFrame {
    StoredMediaFrame {
        track_id: track_id.to_string(),
        frame_key: format!("f{decode_index:04}"),
        decode_index,
        source_pts_ticks: pts,
        duration_ticks: None,
        keyframe: false,
        sample_roles: Vec::new(),
        width: Some(width),
        height: Some(height),
        display_width: Some(width),
        display_height: Some(height),
        rotation: Some(0),
        sar: None,
        pixel_sha256: None,
        png_cache_key: None,
    }
}

#[test]
fn timed_sampling_plan_targets_mapping_and_geometry() {
    // [3200, 3700) ms at 24/1 Hz -> 12 targets; 3700 is excluded.
    let (normalized, targets) =
        compute_timed_targets(&timed_spec(3200, 3700, Rational::new(24, 1))).unwrap();
    assert_eq!(normalized.sample_rate_hz, Rational::new(24, 1));
    assert_eq!(targets.len(), 12);
    for (index, target) in targets.iter().enumerate() {
        assert_eq!(target.index, index as u32);
        assert_eq!(target.frame_key, format!("s{index:02}"));
        assert_eq!(
            target.target_time,
            expected_target_ms(index as u32, Rational::new(24, 1))
        );
        assert!(target.target_time.as_f64() < 3700.0);
        assert!(target.target_time.as_f64() >= 3200.0 + index as f64 * 1000.0 / 24.0 - 1e-9);
    }
    assert_eq!(targets[0].target_time, Rational::new(3200, 1));
    assert_eq!(targets[11].target_time, Rational::new(10975, 3));

    // Non-divisible durations are ceil-rounded and left-closed right-open.
    let (_, three) = compute_timed_targets(&timed_spec(0, 1000, Rational::new(3, 1))).unwrap();
    assert_eq!(three.len(), 3);
    assert_eq!(three[0].target_time, Rational::new(0, 1));
    assert_eq!(three[1].target_time, Rational::new(1000, 3));
    assert_eq!(three[2].target_time, Rational::new(2000, 3));
    let (_, four) = compute_timed_targets(&timed_spec(0, 1001, Rational::new(3, 1))).unwrap();
    assert_eq!(four.len(), 4);
    assert_eq!(four[3].target_time, Rational::new(1000, 1));

    // Validation failures.
    let zero_duration =
        compute_timed_targets(&timed_spec(100, 100, Rational::new(24, 1))).unwrap_err();
    assert_eq!(zero_duration.code, ErrorCode::InvalidRequest);
    assert_eq!(zero_duration.details["reason"], json!("out_of_range"));
    assert_eq!(zero_duration.details["field"], json!("timed.end_ms"));
    let zero_num = compute_timed_targets(&timed_spec(0, 1000, Rational::new(0, 1))).unwrap_err();
    assert_eq!(zero_num.details["reason"], json!("invalid_rational"));
    let zero_den = compute_timed_targets(&timed_spec(0, 1000, Rational::new(24, 0))).unwrap_err();
    assert_eq!(zero_den.details["reason"], json!("invalid_rational"));
    let too_many =
        compute_timed_targets(&timed_spec(0, 100_000, Rational::new(24, 1))).unwrap_err();
    assert_eq!(
        too_many.details["reason"],
        json!("timed_target_limit_exceeded")
    );
    assert_eq!(too_many.details["max_targets"], json!(1024));

    // VFR interval mapping: [pts_i, pts_{i+1}), edge clamping and repeated slots.
    let track = sample_track(Rational::new(1, 1000), 0, 16, 8);
    let frames = vec![
        sample_frame("v0", 0, 0, 16, 8),
        sample_frame("v0", 1, 200, 16, 8),
        sample_frame("v0", 2, 700, 16, 8),
    ];
    let plan = TimedSamplingPlan {
        version_id: "ver".to_string(),
        track_id: "v0".to_string(),
        time_base: track.time_base,
        spec: timed_spec(0, 1000, Rational::new(10, 1)),
        start_ms: 0,
        end_ms: 1000,
        target_count: 6,
        targets: vec![
            TimedTargetTime {
                index: 0,
                frame_key: "s00".to_string(),
                target_time: Rational::new(0, 1),
                target_time_ms: 0.0,
            },
            TimedTargetTime {
                index: 1,
                frame_key: "s01".to_string(),
                target_time: Rational::new(100, 1),
                target_time_ms: 100.0,
            },
            TimedTargetTime {
                index: 2,
                frame_key: "s02".to_string(),
                target_time: Rational::new(250, 1),
                target_time_ms: 250.0,
            },
            TimedTargetTime {
                index: 3,
                frame_key: "s03".to_string(),
                target_time: Rational::new(650, 1),
                target_time_ms: 650.0,
            },
            TimedTargetTime {
                index: 4,
                frame_key: "s04".to_string(),
                target_time: Rational::new(700, 1),
                target_time_ms: 700.0,
            },
            TimedTargetTime {
                index: 5,
                frame_key: "s05".to_string(),
                target_time: Rational::new(1500, 1),
                target_time_ms: 1500.0,
            },
        ],
        mapping_policy: "display_interval_clamp_edges".to_string(),
        extractor: ProcessorRef {
            id: "shiori-ffmpeg-frame".to_string(),
            version: "1".to_string(),
        },
        tools: Vec::new(),
    };
    let mapped = map_targets_to_frames(&plan, &track, &frames).unwrap();
    let indices: Vec<u32> = mapped.iter().map(|target| target.decode_index).collect();
    assert_eq!(indices, vec![0, 0, 1, 1, 2, 2]);
    for (index, target) in mapped.iter().enumerate() {
        assert_eq!(target.index, index as u32);
        assert_eq!(target.frame_key, format!("s{index:02}"));
    }
    // Distinct target slots sharing one source frame stay separate.
    assert_eq!(mapped[2].source_frame_key, "f0001");
    assert_eq!(mapped[3].source_frame_key, "f0001");
    assert_eq!(mapped[2].frame_key, "s02");
    assert_eq!(mapped[3].frame_key, "s03");
    // Non-zero track start_pts: timeline origin is start_pts.
    let shifted_track = sample_track(Rational::new(1, 1000), 1000, 16, 8);
    let shifted_frames = vec![
        sample_frame("v0", 0, 1000, 16, 8),
        sample_frame("v0", 1, 1200, 16, 8),
    ];
    let mut shifted_plan = plan.clone();
    shifted_plan.targets = vec![
        TimedTargetTime {
            index: 0,
            frame_key: "s00".to_string(),
            target_time: Rational::new(100, 1),
            target_time_ms: 100.0,
        },
        TimedTargetTime {
            index: 1,
            frame_key: "s01".to_string(),
            target_time: Rational::new(250, 1),
            target_time_ms: 250.0,
        },
    ];
    let shifted = map_targets_to_frames(&shifted_plan, &shifted_track, &shifted_frames).unwrap();
    assert_eq!(shifted[0].decode_index, 0);
    assert_eq!(shifted[1].decode_index, 1);

    // Geometry: rotation swaps canvas dimensions; SAR recorded and applied to
    // logical display dimensions without resampling source pixels.
    assert_eq!(output_canvas_size(16, 8, 0), (16, 8));
    assert_eq!(output_canvas_size(16, 8, 90), (8, 16));
    assert_eq!(output_canvas_size(16, 8, 270), (8, 16));
    assert_eq!(output_canvas_size(16, 8, 180), (16, 8));
    assert_eq!(
        logical_display_dimensions(16, 8, Some(Rational::new(2, 1)), 0),
        (32, 8)
    );
    assert_eq!(
        logical_display_dimensions(16, 8, Some(Rational::new(2, 1)), 90),
        (8, 32)
    );
    let red = [255u8, 0, 0, 255];
    let blue = [0u8, 0, 255, 255];
    let two_pixels = [red, blue].concat();
    let (rotated90, w90, h90) = rotate_rgba(&two_pixels, 2, 1, 90).unwrap();
    assert_eq!((w90, h90), (1, 2));
    assert_eq!(&rotated90[..4], &blue);
    assert_eq!(&rotated90[4..8], &red);
    let (rotated270, w270, h270) = rotate_rgba(&two_pixels, 2, 1, 270).unwrap();
    assert_eq!((w270, h270), (1, 2));
    assert_eq!(&rotated270[..4], &red);
    assert_eq!(&rotated270[4..8], &blue);
    let (rotated180, w180, h180) = rotate_rgba(&two_pixels, 2, 1, 180).unwrap();
    assert_eq!((w180, h180), (2, 1));
    assert_eq!(&rotated180[..4], &blue);
    assert_eq!(&rotated180[4..8], &red);
}

// ---------------------------------------------------------------------------
// Schema v19 migration, backup validation and restore lazy rebuild
// ---------------------------------------------------------------------------

fn downgrade_to_v18(library: &Path) {
    let conn = Connection::open(library.join("catalog.db")).unwrap();
    conn.execute_batch(
        "PRAGMA foreign_keys = OFF;
         DROP INDEX IF EXISTS idx_content_units_timed;
         ALTER TABLE content_units DROP COLUMN track_id;
         ALTER TABLE content_units DROP COLUMN start_ms;
         ALTER TABLE content_units DROP COLUMN end_ms;
         DROP TABLE IF EXISTS media_frames;
         DROP TABLE IF EXISTS timed_tracks;
         DROP TABLE IF EXISTS media_checkpoints;
         DROP TABLE IF EXISTS media_index_state;
         UPDATE asset_classes
         SET support_status = 'reserved', description = 'Reserved for video and audio assets (phase 5.2).'
         WHERE class_id = 'timed_media';
         DELETE FROM analysis_policies WHERE task_kind = 'transcription';
         DROP TABLE IF EXISTS transfer_receipts;
         DROP TABLE IF EXISTS conflict_decisions;
         DELETE FROM settings WHERE key = 'event_stream_epoch';
         DELETE FROM schema_migrations WHERE version IN (19, 20, 21, 22, 23);",
    )
    .expect("downgrade to v18");
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    let meta_path = library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(18);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();
}

#[test]
fn schema_v19_migration_backup_restore_and_lazy_rebuild() {
    let mut ws = Workspace::start();
    ws.write("notes/schema.txt", b"timed schema keyword alpha beta");
    let (asset_id, version_id) = ws.import_one("notes/schema.txt");
    let before_asset = ws.get_asset(&asset_id);
    ws.stop();

    downgrade_to_v18(&ws.library);
    ws.restart();
    let info = ws.admin.admin_server_info().expect("server info");
    assert_eq!(info.server.library_schema_version, 23);
    let backups: Vec<String> = fs::read_dir(ws.library.join("backups"))
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        backups
            .iter()
            .any(|name| name.starts_with("migration-v18-to-v23-")),
        "{backups:?}"
    );
    // Existing asset, version and content units survived; new tables are empty.
    let after_asset = ws.get_asset(&asset_id);
    assert_eq!(
        after_asset.current_version_id,
        before_asset.current_version_id
    );
    assert_eq!(after_asset.asset_class, AssetClass::Document);
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect preserved content");
    assert_eq!(inspect.profile.parse_state, ContentParseState::Parsed);
    assert!(inspect.units_summary.total > 0);
    assert!(inspect.tracks.is_empty());
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let schema: i64 = db
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(schema, 23);
        for table in ["timed_tracks", "media_frames", "media_checkpoints"] {
            let count: i64 = db
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, 0, "{table}");
        }
        let columns: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('content_units')
                 WHERE name IN ('track_id', 'start_ms', 'end_ms')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(columns, 3);
        let support: String = db
            .query_row(
                "SELECT support_status FROM asset_classes WHERE class_id = 'timed_media'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(support, "supported");

        // Insert derived timed rows to prove restore clears them.
        db.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        db.execute(
            "INSERT INTO timed_tracks(
                version_id, track_id, stream_index, kind, codec, time_base_num,
                time_base_den, start_pts, metadata_json, created_at
             ) VALUES (?1, 'v0', 0, 'video', 'dummy', 1, 1000, 0, '{}', ?2)",
            params![version_id, TEST_CLOCK],
        )
        .unwrap();
        db.execute(
            "INSERT INTO media_frames(
                version_id, track_id, frame_key, decode_index, source_pts_ticks,
                keyframe, sample_roles_json, created_at
             ) VALUES (?1, 'v0', 'f0000', 0, 0, 1, '[]', ?2)",
            params![version_id, TEST_CLOCK],
        )
        .unwrap();
        db.execute(
            "INSERT INTO media_checkpoints(
                checkpoint_key, version_id, track_id, stage, status, cursor_json, updated_at
             ) VALUES ('cp1', ?1, 'v0', 'probe', 'done', '{}', ?2)",
            params![version_id, TEST_CLOCK],
        )
        .unwrap();
    }

    // v19 backup verification and negative validation for new tables/columns.
    let backup_parent = ws._tmp.path().join("backups-out");
    fs::create_dir_all(&backup_parent).unwrap();
    let backup_dir = backup_parent.join("good");
    let backup = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            Some("backup-v19"),
        )
        .expect("create backup");
    assert_eq!(backup.library_schema_version, 23);
    let verified = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: backup.path.clone(),
        })
        .expect("verify backup");
    assert!(verified.valid, "{verified:?}");
    assert_eq!(verified.library_schema_version, Some(23));

    let backup_path = PathBuf::from(&backup.path);
    let missing_table = ws._tmp.path().join("bad-missing-timed-table");
    copy_dir_recursive(&backup_path, &missing_table);
    {
        let db = Connection::open(missing_table.join("catalog.db")).unwrap();
        db.execute_batch("DROP TABLE media_checkpoints;").unwrap();
    }
    let verify_missing = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: missing_table.to_string_lossy().into_owned(),
        })
        .expect("verify missing table");
    assert!(!verify_missing.valid);
    assert!(
        verify_missing
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"
                && issue
                    .detail
                    .as_deref()
                    .is_some_and(|detail| detail.contains("schema v19")
                        && detail.contains("media_checkpoints"))),
        "{verify_missing:?}"
    );

    let missing_column = ws._tmp.path().join("bad-missing-timed-column");
    copy_dir_recursive(&backup_path, &missing_column);
    {
        let db = Connection::open(missing_column.join("catalog.db")).unwrap();
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP INDEX IF EXISTS idx_content_units_timed;
             ALTER TABLE content_units DROP COLUMN track_id;",
        )
        .unwrap();
    }
    let verify_column = ws
        .admin
        .admin_backup_verify(&BackupVerifyParams {
            path: missing_column.to_string_lossy().into_owned(),
        })
        .expect("verify missing column");
    assert!(!verify_column.valid);
    assert!(
        verify_column
            .issues
            .iter()
            .any(|issue| issue.code == "catalog_integrity_failed"
                && issue
                    .detail
                    .as_deref()
                    .is_some_and(|detail| detail.contains("schema v19")
                        && detail.contains("content_units.track_id"))),
        "{verify_column:?}"
    );

    // Restore clears derived content/timed tables; content inspect lazily
    // re-derives the text profile and units from the immutable package.
    let restore_target = ws._tmp.path().join("restored-library");
    let restore = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup.path.clone(),
                target_path: restore_target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(backup.snapshot_sha256.clone()),
            },
            Some("restore-v19"),
        )
        .expect("restore");
    assert_eq!(restore.library_schema_version, 23);
    assert!(restore.derived_cleared);
    {
        let db = Connection::open(restore_target.join("catalog.db")).unwrap();
        for table in [
            "timed_tracks",
            "media_frames",
            "media_checkpoints",
            "content_profiles",
            "content_units",
        ] {
            let count: i64 = db
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, 0, "restore should clear {table}");
        }
    }
    let restore_runtime = ws._tmp.path().join("restored-runtime");
    let restore_log = ws._tmp.path().join("restored-core.log");
    let (proc, mut restored_admin) = CoreProc::start(
        &restore_target,
        &restore_runtime,
        &restore_log,
        &[("SHIORI_ALLOW_TEST_FAULTS", "1")],
    );
    let rebuilt = restored_admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect rebuilt");
    assert_eq!(rebuilt.profile.parse_state, ContentParseState::Parsed);
    assert!(rebuilt.units_summary.total > 0);
    proc.stop();
}

// ---------------------------------------------------------------------------
// Placeholder video tests
// ---------------------------------------------------------------------------

#[test]
fn timed_video_import_preview_export_save_as_and_replace() {
    if !require_ffmpeg_or_skip("timed video integration test") {
        return;
    }
    let mut ws = Workspace::start();
    fs::create_dir_all(ws.root.join("media")).unwrap();
    let clip_path = ws.root.join("media/clip.mkv");
    generate_clip(&clip_path, CLIP_FRAMES, CLIP_SEED);
    let original_clip_bytes = fs::read(&clip_path).unwrap();
    let (asset_id, version_id) = ws.import_one("media/clip.mkv");
    let asset = ws.get_asset(&asset_id);
    assert_eq!(asset.asset_class, AssetClass::TimedMedia);
    assert_eq!(asset.version.frame_map.mode, FrameStructureMode::None);
    assert!(asset.version.frame_map.frames.is_empty());
    assert!(asset.version.sequences.is_empty());
    assert_eq!(asset.version.file_refs.len(), 1);
    assert_eq!(asset.version.file_refs[0].mime, "video/x-matroska");

    let info = ws.admin.server_info().expect("server info");
    assert!(
        info.supported_asset_classes
            .contains(&AssetClass::TimedMedia)
    );

    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect timed");
    assert_eq!(inspect.capability.asset_class, AssetClass::TimedMedia);
    assert!(inspect.capability.supported);
    assert_eq!(inspect.capability.format_id, "mkv");
    assert_eq!(
        inspect.capability.preview_via.as_deref(),
        Some("previews.timed")
    );
    assert_eq!(inspect.profile.parse_state, ContentParseState::Parsed);
    assert_eq!(inspect.profile.preview_state, ContentPreviewState::Ready);
    assert_eq!(inspect.tracks.len(), 1);
    let track = &inspect.tracks[0];
    assert_eq!(track.track_id, "v0");
    assert_eq!(track.stream_index, 0);
    assert_eq!(track.kind, TimedTrackKind::Video);
    assert_eq!(track.codec, "ffv1");
    assert_eq!(track.time_base, Rational::new(1, 1000));
    assert_eq!(track.start_pts, 0);
    assert_eq!(track.width, Some(CLIP_WIDTH));
    assert_eq!(track.height, Some(CLIP_HEIGHT));
    assert_eq!(track.display_width, Some(CLIP_WIDTH));
    assert_eq!(track.display_height, Some(CLIP_HEIGHT));
    assert_eq!(
        track.frame_rate,
        Some(Rational::new(u64::from(CLIP_FPS), 1))
    );
    assert!(
        track
            .duration_ms
            .is_some_and(|ms| (3900..=4100).contains(&ms))
    );
    assert!(inspect.profile.statistics["frame_count"].as_u64().unwrap() >= 90);
    for required in ["ffmpeg", "ffprobe"] {
        let tool = inspect
            .profile
            .tools
            .iter()
            .find(|tool| tool.id == required)
            .unwrap_or_else(|| panic!("missing tool {required}"));
        assert!(tool.available, "{tool:?}");
        assert!(tool.required, "{tool:?}");
        assert!(tool.version.is_some(), "{tool:?}");
    }

    let formats = ws.admin.content_formats().expect("formats");
    let class = formats
        .asset_classes
        .iter()
        .find(|class| class.class_id == "timed_media")
        .unwrap();
    assert!(class.supported);
    assert!(class.formats.contains(&"mkv".to_string()));
    let mkv = formats
        .formats
        .iter()
        .find(|format| format.format_id == "mkv")
        .unwrap();
    assert_eq!(mkv.asset_class, AssetClass::TimedMedia);
    assert!(mkv.capabilities.parse);
    assert!(mkv.capabilities.preview);
    assert!(!mkv.capabilities.frames);
    assert!(
        mkv.tools
            .iter()
            .all(|tool| tool.available && tool.required && tool.version.is_some()),
        "{:?}",
        mkv.tools
    );

    let content_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: asset_id.clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("content preview");
    assert_eq!(content_preview.kind, ContentPreviewKind::TimedTimeline);
    let timeline = content_preview.timed.as_ref().unwrap();
    assert_eq!(timeline.preview_via, "previews.timed");
    assert_eq!(timeline.tracks.len(), 1);
    assert_eq!(timeline.tracks[0].track_id, "v0");

    // previews.get points timed_media at previews.timed.
    let previews_get_error = expect_api_error(ws.admin.previews_get(&PreviewsGetParams {
        asset_id: asset_id.clone(),
        version_id: None,
        kind: PreviewKind::Filmstrip,
        sequence: None,
        frame_key: None,
        frame_selector: None,
        background: None,
        columns: None,
    }));
    assert_eq!(previews_get_error.code, ErrorCode::UnsupportedType);
    assert_eq!(
        previews_get_error.details["preview_method"],
        json!("previews.timed")
    );
    assert_eq!(
        previews_get_error.details["reason"],
        json!("unsupported_asset_class")
    );

    let rate = Rational::new(24, 1);
    let spec = timed_spec(3200, 3700, rate);
    let timed = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: None,
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 3200,
            end_ms: 3700,
            sample_rate_hz: rate,
            columns: None,
            background: Some(PreviewBackground::Checkerboard),
            inline: None,
        })
        .expect("timed preview");
    let manifest = timed.preview.clone();
    assert_eq!(manifest.kind, PreviewKind::Filmstrip);
    assert_eq!(manifest.processor.id, "shiori-timed-preview");
    assert_eq!(manifest.processor.version, "1");
    let meta = manifest.timed.as_ref().expect("timed meta");
    assert_eq!(meta.track_id, "v0");
    assert_eq!(meta.time_base, Rational::new(1, 1000));
    assert_eq!(meta.plan.target_count, 12);
    assert_eq!(meta.plan.targets.len(), 12);
    assert_eq!(meta.spec.sample_rate_hz, rate);
    assert_eq!(manifest.frames.len(), 12);
    let mut expected_decode_indices = Vec::new();
    for (index, frame) in manifest.frames.iter().enumerate() {
        let expected_target = expected_target_ms(index as u32, rate);
        let target_ms = expected_target.as_f64();
        let decode_index = expected_decode_index(target_ms, CLIP_FRAMES);
        expected_decode_indices.push(decode_index);
        assert_eq!(frame.index, index as u32);
        assert_eq!(frame.label, index as u32 + 1);
        assert_eq!(frame.frame_key, format!("s{index:02}"));
        assert_eq!(frame.target_time, Some(expected_target));
        assert_eq!(frame.target_time_ms, Some(target_ms));
        assert_eq!(frame.decode_index, Some(decode_index));
        assert_eq!(frame.source_frame_key, Some(format!("f{decode_index:04}")));
        assert_eq!(
            frame.source_pts_ticks,
            Some(expected_pts_ms(decode_index, CLIP_FPS))
        );
        assert_eq!(frame.source_pts_time_base, Some(Rational::new(1, 1000)));
        assert_eq!(
            frame.pixel_sha256,
            expected_pixel_sha(CLIP_WIDTH, CLIP_HEIGHT, decode_index, CLIP_SEED)
        );
        assert_eq!(
            frame.source_rect,
            Rect {
                x: 0,
                y: 0,
                width: CLIP_WIDTH,
                height: CLIP_HEIGHT
            }
        );
        assert!(frame.preview_rect.width == CLIP_WIDTH && frame.preview_rect.height == CLIP_HEIGHT);
    }
    let cache_path = ws
        .library
        .join("derived/previews")
        .join(format!("{}.png", manifest.preview_id));
    assert!(cache_path.is_file());
    let read = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: manifest.preview_id.clone(),
            max_size: None,
        })
        .expect("read timed preview");
    assert_eq!(read.mime, "image/png");
    assert_eq!(read.preview.preview_id, manifest.preview_id);
    let png_bytes = base64::engine::general_purpose::STANDARD
        .decode(&read.data_base64)
        .unwrap();
    assert_eq!(png_bytes.len() as u64, read.byte_length);
    assert_eq!(
        shiori_core::process::auth::sha256_hex(&png_bytes),
        read.image_sha256
    );
    let decoded = shiori_core::preview::media::decode_png_bytes(&png_bytes).unwrap();
    assert_eq!(
        (decoded.width, decoded.height),
        (manifest.width, manifest.height)
    );

    // Deterministic repeated call and inline option.
    let again = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: None,
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 3200,
            end_ms: 3700,
            sample_rate_hz: rate,
            columns: None,
            background: Some(PreviewBackground::Checkerboard),
            inline: Some(true),
        })
        .expect("timed preview inline");
    assert_eq!(again.preview.preview_id, manifest.preview_id);
    let inline = again.inline.as_ref().expect("inline");
    assert_eq!(inline.image_sha256, read.image_sha256);

    // Contact sheet with explicit columns and background changes cache identity.
    let sheet = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: None,
            track_id: None,
            kind: Some(PreviewKind::ContactSheet),
            start_ms: 3200,
            end_ms: 3700,
            sample_rate_hz: rate,
            columns: Some(3),
            background: Some(PreviewBackground::Dark),
            inline: None,
        })
        .expect("timed contact sheet");
    assert_ne!(sheet.preview.preview_id, manifest.preview_id);
    assert_eq!(sheet.preview.frames.len(), 12);
    assert_eq!(sheet.preview.timed.as_ref().unwrap().columns, 3);
    ws.admin
        .previews_read(&PreviewReadParams {
            preview_id: sheet.preview.preview_id.clone(),
            max_size: None,
        })
        .expect("read contact sheet");

    // Missing cache PNG is rebuilt from the immutable source with identical bytes.
    fs::remove_file(&cache_path).unwrap();
    let rebuilt = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: manifest.preview_id.clone(),
            max_size: None,
        })
        .expect("rebuild timed preview cache");
    assert_eq!(rebuilt.image_sha256, read.image_sha256);
    assert!(cache_path.is_file());

    // Invalid preview requests.
    let zero_range = expect_api_error(ws.admin.previews_timed(&PreviewsTimedParams {
        asset_id: asset_id.clone(),
        version_id: None,
        track_id: None,
        kind: Some(PreviewKind::Filmstrip),
        start_ms: 3200,
        end_ms: 3200,
        sample_rate_hz: rate,
        columns: None,
        background: None,
        inline: None,
    }));
    assert_eq!(zero_range.details["field"], json!("end_ms"));
    assert_eq!(zero_range.details["reason"], json!("out_of_range"));
    let bad_rate = expect_api_error(ws.admin.previews_timed(&PreviewsTimedParams {
        asset_id: asset_id.clone(),
        version_id: None,
        track_id: None,
        kind: Some(PreviewKind::Filmstrip),
        start_ms: 0,
        end_ms: 1000,
        sample_rate_hz: Rational::new(0, 1),
        columns: None,
        background: None,
        inline: None,
    }));
    assert_eq!(bad_rate.details["field"], json!("sample_rate_hz"));
    assert_eq!(bad_rate.details["reason"], json!("invalid_rational"));
    let too_many = expect_api_error(ws.admin.previews_timed(&PreviewsTimedParams {
        asset_id: asset_id.clone(),
        version_id: None,
        track_id: None,
        kind: Some(PreviewKind::Filmstrip),
        start_ms: 0,
        end_ms: 100_000,
        sample_rate_hz: rate,
        columns: None,
        background: None,
        inline: None,
    }));
    assert_eq!(
        too_many.details["reason"],
        json!("timed_target_limit_exceeded")
    );
    let bad_track = expect_api_error(ws.admin.previews_timed(&PreviewsTimedParams {
        asset_id: asset_id.clone(),
        version_id: None,
        track_id: Some("missing".to_string()),
        kind: Some(PreviewKind::Filmstrip),
        start_ms: 3200,
        end_ms: 3700,
        sample_rate_hz: rate,
        columns: None,
        background: None,
        inline: None,
    }));
    assert_eq!(bad_track.details["field"], json!("track_id"));
    assert_eq!(bad_track.details["reason"], json!("track_not_found"));
    let bad_kind = expect_api_error(ws.admin.previews_timed(&PreviewsTimedParams {
        asset_id: asset_id.clone(),
        version_id: None,
        track_id: None,
        kind: Some(PreviewKind::Frame),
        start_ms: 3200,
        end_ms: 3700,
        sample_rate_hz: rate,
        columns: None,
        background: None,
        inline: None,
    }));
    assert_eq!(
        bad_kind.details["reason"],
        json!("unsupported_preview_kind")
    );

    // Timed export to an external target directory.
    let export_target = ws._tmp.path().join("export-timed");
    fs::create_dir_all(&export_target).unwrap();
    let export_submit = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: export_target.to_string_lossy().into_owned(),
                relative_dir: Some("frames".to_string()),
                spec: Some(ExportSpec {
                    mode: Some(ExportMode::TimedFrames),
                    format: Some(ExportFormat::Png),
                    selection: None,
                    timed: Some(spec.clone()),
                }),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: Some(version_id.clone()),
                }],
            },
            Some("timed-export"),
        )
        .expect("submit timed export");
    assert_eq!(export_submit.processor.id, "shiori-export-timed");
    assert_eq!(export_submit.processor.version, "1");
    assert_eq!(export_submit.items.len(), 1);
    assert_eq!(export_submit.items[0].asset_class, AssetClass::TimedMedia);
    assert_eq!(export_submit.items[0].output_count, 12);
    let export_job = ws.wait_job(&export_submit.job_id);
    assert_eq!(export_job.status, JobStatus::Succeeded, "{export_job:?}");
    let export_result = match export_job.result.expect("export result") {
        JobResult::ExportAssets(result) => result,
        other => panic!("unexpected result {other:?}"),
    };
    assert!(!export_result.aborted);
    assert_eq!(export_result.success_count, 1);
    assert_eq!(export_result.items[0].output_count, 12);
    let delivery = ws
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: export_submit.delivery_id.clone(),
            include_manifest: Some(true),
        })
        .expect("delivery get");
    assert_eq!(delivery.delivery.status, DeliveryStatus::Delivered);
    assert_eq!(delivery.delivery.processor.id, "shiori-export-timed");
    assert_eq!(
        delivery.delivery.manifest_sha256.as_deref(),
        Some(export_result.manifest_sha256.as_str())
    );
    let manifest_json = delivery.manifest_json.clone().expect("manifest json");
    let manifest_bytes = fs::read(export_target.join("frames/manifest.json")).unwrap();
    assert_eq!(manifest_bytes, manifest_json.as_bytes());
    assert_eq!(
        shiori_core::process::auth::sha256_hex(&manifest_bytes),
        export_result.manifest_sha256
    );
    let export_manifest: ExportManifest = serde_json::from_str(&manifest_json).unwrap();
    assert_eq!(export_manifest.schema, "shiori-export-manifest-v1");
    let export_item = &export_manifest.items[0];
    assert_eq!(export_item.source.asset_id, asset_id);
    assert_eq!(export_item.source.asset_class, AssetClass::TimedMedia);
    assert_eq!(export_item.frame_map.mode, FrameStructureMode::None);
    assert!(export_item.frame_map.frames.is_empty());
    assert!(export_item.sequences.is_empty());
    assert_eq!(export_item.processor.id, "shiori-export-timed");
    assert_eq!(export_item.processor.version, "1");
    assert!(
        export_item
            .processor
            .tools
            .as_ref()
            .unwrap()
            .iter()
            .any(|tool| tool.id == "ffmpeg" && !tool.version.is_empty())
    );
    let timed_frames = export_item.timed_frames.as_ref().expect("timed_frames");
    assert_eq!(timed_frames.track_id, "v0");
    assert_eq!(timed_frames.time_base, Rational::new(1, 1000));
    assert_eq!(timed_frames.spec.sample_rate_hz, rate);
    assert_eq!(timed_frames.plan.target_count, 12);
    assert_eq!(timed_frames.frames.len(), 12);
    assert_eq!(export_item.outputs.len(), 12);
    for (index, output) in export_item.outputs.iter().enumerate() {
        assert_eq!(output.index, index as u32);
        let expected_path = format!("items/0000/timed/frame-{index:04}.png");
        assert_eq!(output.path, expected_path);
        assert_eq!(output.mime, "image/png");
        let expected_key = format!("s{index:02}");
        assert_eq!(output.frame_key.as_deref(), Some(expected_key.as_str()));
        let file_bytes = fs::read(export_target.join("frames").join(&expected_path)).unwrap();
        assert_eq!(file_bytes.len() as u64, output.size_bytes);
        assert_eq!(
            shiori_core::process::auth::sha256_hex(&file_bytes),
            output.sha256
        );
        let decoded = shiori_core::preview::media::decode_png_bytes(&file_bytes).unwrap();
        assert_eq!((decoded.width, decoded.height), (CLIP_WIDTH, CLIP_HEIGHT));
        let frame = &timed_frames.frames[index];
        let preview_frame = &manifest.frames[index];
        assert_eq!(frame.index, index as u32);
        assert_eq!(frame.frame_key, expected_key);
        assert_eq!(frame.target_time, expected_target_ms(index as u32, rate));
        assert_eq!(frame.target_time, preview_frame.target_time.unwrap());
        assert_eq!(
            frame.source_pts_ticks,
            preview_frame.source_pts_ticks.unwrap()
        );
        assert_eq!(frame.decode_index, preview_frame.decode_index.unwrap());
        assert_eq!(
            frame.source_frame_key,
            preview_frame.source_frame_key.clone().unwrap()
        );
        assert_eq!(frame.decode_index, expected_decode_indices[index]);
        assert_eq!(
            frame.pixel_sha256,
            expected_pixel_sha(
                CLIP_WIDTH,
                CLIP_HEIGHT,
                expected_decode_indices[index],
                CLIP_SEED
            )
        );
        assert_eq!(
            shiori_core::process::auth::sha256_hex(&decoded.rgba),
            frame.pixel_sha256
        );
        assert_eq!(
            frame.display_size,
            Size {
                width: CLIP_WIDTH,
                height: CLIP_HEIGHT
            }
        );
    }

    // Source package export keeps the original video bytes unchanged.
    let package_target = ws._tmp.path().join("export-source");
    fs::create_dir_all(&package_target).unwrap();
    let package_submit = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: package_target.to_string_lossy().into_owned(),
                relative_dir: Some("source".to_string()),
                spec: Some(ExportSpec {
                    mode: Some(ExportMode::SourceFiles),
                    format: Some(ExportFormat::Png),
                    selection: None,
                    timed: None,
                }),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: Some(version_id.clone()),
                }],
            },
            Some("timed-source-export"),
        )
        .expect("submit source export");
    assert_eq!(package_submit.processor.id, "shiori-export-package");
    let package_job = ws.wait_job(&package_submit.job_id);
    assert_eq!(package_job.status, JobStatus::Succeeded, "{package_job:?}");
    assert_eq!(
        fs::read(package_target.join("source/items/0000/source/media/clip.mkv")).unwrap(),
        original_clip_bytes
    );

    // Timed save-as creates a new frame_sequence asset (24 fps default).
    let save_as_selection = SaveAsSelection {
        scope: Some(SelectionScope::Timed),
        sequence: None,
        frame_keys: None,
        timing: None,
        timed: Some(spec.clone()),
    };
    let save_submit = ws
        .admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                selection: Some(save_as_selection.clone()),
                placement: Some(Placement {
                    path: "/timed-frames".to_string(),
                }),
                metadata: Some(json!({"title": "Flash frames"})),
                delivery_id: None,
                delivery_item_index: None,
            },
            Some("save-as-timed"),
        )
        .expect("submit timed save-as");
    let save_job = ws.wait_job(&save_submit.job_id);
    assert_eq!(save_job.status, JobStatus::Succeeded, "{save_job:?}");
    let save_result = match save_job.result.expect("save result") {
        JobResult::SaveAs(result) => result,
        other => panic!("unexpected result {other:?}"),
    };
    assert_eq!(save_result.asset_class, AssetClass::FrameSequence);
    assert_eq!(save_result.source_asset_id, asset_id);
    assert_eq!(save_result.source_version_id, version_id);
    assert_eq!(save_result.frame_count, 12);
    assert_eq!(save_result.file_count, 12);
    assert_eq!(save_result.created_blob_count, 12);
    assert!(save_result.total_bytes > 0);
    let new_asset = ws.get_asset(&save_result.asset_id);
    assert_eq!(new_asset.asset_class, AssetClass::FrameSequence);
    assert_eq!(
        new_asset.metadata.fields.title.as_deref(),
        Some("Flash frames")
    );
    assert!(new_asset.metadata.fields.relations.iter().any(|relation| {
        relation.kind == RelationKind::DerivedFrom && relation.asset_id == asset_id
    }));
    assert_eq!(new_asset.version.file_refs.len(), 12);
    for (index, file_ref) in new_asset.version.file_refs.iter().enumerate() {
        let expected_name = format!("frame-{index:04}.png");
        assert_eq!(file_ref.name, expected_name);
        assert_eq!(file_ref.mime, "image/png");
        assert_eq!(file_ref.relative_path, None);
        if index == 0 {
            assert_eq!(file_ref.role, FileRole::Primary);
            assert_eq!(file_ref.ordinal, 0);
        } else {
            assert_eq!(file_ref.role, FileRole::Attachment);
            assert_eq!(file_ref.ordinal, (index - 1) as u32);
        }
    }
    assert_eq!(new_asset.version.frame_map.mode, FrameStructureMode::Files);
    assert_eq!(new_asset.version.frame_map.frames.len(), 12);
    for (index, frame) in new_asset.version.frame_map.frames.iter().enumerate() {
        assert_eq!(frame.key, format!("f{index:02}"));
        assert_eq!(frame.index, index as u32);
        assert_eq!(
            frame.rect,
            Rect {
                x: 0,
                y: 0,
                width: CLIP_WIDTH,
                height: CLIP_HEIGHT
            }
        );
    }
    assert_eq!(new_asset.version.sequences.len(), 1);
    let sequence = &new_asset.version.sequences[0];
    assert_eq!(sequence.name, "default");
    assert_eq!(
        sequence.frames,
        (0..12)
            .map(|index| format!("f{index:02}"))
            .collect::<Vec<_>>()
    );
    assert_eq!(sequence.fps, Some(24.0));
    assert_eq!(sequence.frame_durations_ms, None);
    assert!(sequence.loop_play);
    assert_eq!(
        new_asset.version.default_sequence.as_deref(),
        Some("default")
    );
    assert_eq!(
        new_asset
            .version
            .frame_structure_summary
            .playback_frame_count,
        Some(12)
    );
    assert_eq!(
        new_asset.version.frame_structure_summary.total_duration_ms,
        Some(500.0)
    );
    let derivation = new_asset.derivation.as_ref().expect("derivation");
    assert_eq!(derivation.source_asset_id, asset_id);
    assert_eq!(derivation.source_version_id, version_id);
    assert_eq!(derivation.processor.id, "shiori-save-as-timed");
    assert_eq!(derivation.processor.version, "1");
    assert_eq!(derivation.selection["scope"], json!("timed"));
    let derived_frames = derivation.selection["frames"].as_array().unwrap();
    assert_eq!(derived_frames.len(), 12);
    for (index, frame) in derived_frames.iter().enumerate() {
        assert_eq!(frame["index"], json!(index));
        assert_eq!(frame["frame_key"], json!(format!("f{index:02}")));
        let expected_target = expected_target_ms(index as u32, rate);
        assert_eq!(
            frame["target_time"],
            json!({"num": expected_target.num, "den": expected_target.den})
        );
        assert_eq!(frame["decode_index"], json!(expected_decode_indices[index]));
        assert_eq!(
            frame["pixel_sha256"],
            json!(expected_pixel_sha(
                CLIP_WIDTH,
                CLIP_HEIGHT,
                expected_decode_indices[index],
                CLIP_SEED
            ))
        );
    }
    assert_eq!(
        derivation.params["extractor"]["id"],
        json!("shiori-ffmpeg-frame")
    );
    assert!(
        derivation.params["tools"]
            .as_array()
            .is_some_and(|tools| !tools.is_empty())
    );

    // New frame sequence asset is previewable and exportable.
    let new_preview = ws
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id: save_result.asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("preview saved sequence");
    assert_eq!(new_preview.frames.len(), 12);
    for (index, frame) in new_preview.frames.iter().enumerate() {
        assert_eq!(
            frame.pixel_sha256,
            expected_pixel_sha(
                CLIP_WIDTH,
                CLIP_HEIGHT,
                expected_decode_indices[index],
                CLIP_SEED
            )
        );
    }
    let new_preview_read = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: new_preview.preview_id.clone(),
            max_size: None,
        })
        .expect("read saved sequence preview");
    assert_eq!(new_preview_read.mime, "image/png");
    let new_export_target = ws._tmp.path().join("export-saved-frames");
    fs::create_dir_all(&new_export_target).unwrap();
    let new_export = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: new_export_target.to_string_lossy().into_owned(),
                relative_dir: Some("out".to_string()),
                spec: None,
                items: vec![ExportItemRequest {
                    asset_id: save_result.asset_id.clone(),
                    version_id: None,
                }],
            },
            Some("export-saved-frames"),
        )
        .expect("export saved frames");
    let new_export_job = ws.wait_job(&new_export.job_id);
    assert_eq!(
        new_export_job.status,
        JobStatus::Succeeded,
        "{new_export_job:?}"
    );

    // Save-as with explicit 12 FPS timing yields a 1 second sequence.
    let slow_submit = ws
        .admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: asset_id.clone(),
                version_id: None,
                selection: Some(SaveAsSelection {
                    scope: Some(SelectionScope::Timed),
                    sequence: None,
                    frame_keys: None,
                    timing: Some(SaveAsTiming {
                        fps: Some(12.0),
                        frame_durations_ms: None,
                        loop_play: false,
                        pivot: None,
                    }),
                    timed: Some(spec.clone()),
                }),
                placement: Some(Placement {
                    path: "/timed-frames-12".to_string(),
                }),
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            Some("save-as-timed-12"),
        )
        .expect("submit 12fps save-as");
    let slow_job = ws.wait_job(&slow_submit.job_id);
    assert_eq!(slow_job.status, JobStatus::Succeeded, "{slow_job:?}");
    let JobResult::SaveAs(slow_result) = slow_job.result.expect("result") else {
        panic!("expected save as");
    };
    let slow_asset = ws.get_asset(&slow_result.asset_id);
    assert_eq!(slow_asset.version.sequences[0].fps, Some(12.0));
    assert!(!slow_asset.version.sequences[0].loop_play);
    assert_eq!(
        slow_asset.version.frame_structure_summary.total_duration_ms,
        Some(1000.0)
    );

    // Delivery-bound save-as verifies the exported plan/frames from the
    // immutable source; mismatched specs are rejected.
    let delivery_save = ws
        .admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                selection: Some(save_as_selection.clone()),
                placement: Some(Placement {
                    path: "/timed-delivery".to_string(),
                }),
                metadata: None,
                delivery_id: Some(export_submit.delivery_id.clone()),
                delivery_item_index: Some(0),
            },
            Some("save-as-timed-delivery"),
        )
        .expect("submit delivery save-as");
    let delivery_save_job = ws.wait_job(&delivery_save.job_id);
    assert_eq!(
        delivery_save_job.status,
        JobStatus::Succeeded,
        "{delivery_save_job:?}"
    );
    let JobResult::SaveAs(delivery_save_result) = delivery_save_job.result.expect("result") else {
        panic!("expected save as");
    };
    let delivery_asset = ws.get_asset(&delivery_save_result.asset_id);
    let delivery_derivation = delivery_asset.derivation.as_ref().expect("derivation");
    assert_eq!(
        delivery_derivation.source_delivery_id.as_deref(),
        Some(export_submit.delivery_id.as_str())
    );
    assert_eq!(delivery_derivation.source_delivery_item_index, Some(0));

    let mismatch = expect_api_error(ws.admin.assets_save_as(
        &SaveAsParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            selection: Some(SaveAsSelection {
                scope: Some(SelectionScope::Timed),
                sequence: None,
                frame_keys: None,
                timing: None,
                timed: Some(timed_spec(3000, 3700, rate)),
            }),
            placement: Some(Placement {
                path: "/timed-mismatch".to_string(),
            }),
            metadata: None,
            delivery_id: Some(export_submit.delivery_id.clone()),
            delivery_item_index: Some(0),
        },
        None,
    ));
    assert_eq!(mismatch.code, ErrorCode::InvalidRequest);
    assert_eq!(mismatch.details["field"], json!("delivery_item_index"));
    assert_eq!(mismatch.details["reason"], json!("delivery_timed_mismatch"));

    // Tampering the stored delivery manifest pixel digest makes the worker
    // re-extraction comparison fail with a stable reason.
    let assets_before: i64 = {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.query_row("SELECT COUNT(*) FROM assets", [], |row| row.get(0))
            .unwrap()
    };
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let raw: String = db
            .query_row(
                "SELECT manifest_json FROM export_deliveries WHERE delivery_id = ?1",
                params![export_submit.delivery_id],
                |row| row.get(0),
            )
            .unwrap();
        let mut tampered: Value = serde_json::from_str(&raw).unwrap();
        tampered["items"][0]["timed_frames"]["frames"][0]["pixel_sha256"] = json!("0".repeat(64));
        db.execute(
            "UPDATE export_deliveries SET manifest_json = ?1 WHERE delivery_id = ?2",
            params![
                serde_json::to_string(&tampered).unwrap(),
                export_submit.delivery_id
            ],
        )
        .unwrap();
    }
    let tampered_submit = ws
        .admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                selection: Some(save_as_selection.clone()),
                placement: Some(Placement {
                    path: "/timed-tampered".to_string(),
                }),
                metadata: None,
                delivery_id: Some(export_submit.delivery_id.clone()),
                delivery_item_index: Some(0),
            },
            Some("save-as-timed-tampered"),
        )
        .expect("submit tampered delivery save-as");
    let tampered_job = ws.wait_job(&tampered_submit.job_id);
    assert_eq!(tampered_job.status, JobStatus::Failed, "{tampered_job:?}");
    assert_eq!(
        tampered_job.error.as_ref().unwrap().details["reason"],
        json!("delivery_verification_failed")
    );
    let assets_after: i64 = {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.query_row("SELECT COUNT(*) FROM assets", [], |row| row.get(0))
            .unwrap()
    };
    assert_eq!(assets_after, assets_before);

    // Replace the video with a new version: old derived rows are cleaned,
    // the new current version re-probes, and the old immutable version still
    // resolves lazily from its own blob.
    let root_id = ws.add_root();
    let clip2_path = ws.root.join("media/clip2.mkv");
    let new_seed = 3u8;
    generate_clip(&clip2_path, CLIP_FRAMES, new_seed);
    let replaced = ws
        .admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset_id.clone(),
                expected_version: version_id.clone(),
                root_id: Some(root_id),
                upload_id: None,
                source: "media/clip2.mkv".to_string(),
                files: None,
                frame_structure: None,
                reuse_frame_structure: None,
                dry_run: None,
            },
            Some("replace-timed"),
        )
        .expect("replace timed content");
    assert!(replaced.applied);
    let new_version_id = replaced.new_version_id.clone().expect("new version");
    assert_ne!(new_version_id, version_id);
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let old_tracks: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM timed_tracks WHERE version_id = ?1",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        let old_frames: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM media_frames WHERE version_id = ?1",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(old_tracks, 0);
        assert_eq!(old_frames, 0);
    }
    let after_replace = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: None,
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 3200,
            end_ms: 3700,
            sample_rate_hz: rate,
            columns: None,
            background: Some(PreviewBackground::Checkerboard),
            inline: None,
        })
        .expect("preview new version");
    assert_eq!(after_replace.preview.version_id, new_version_id);
    assert_eq!(
        after_replace.preview.frames[0].pixel_sha256,
        expected_pixel_sha(
            CLIP_WIDTH,
            CLIP_HEIGHT,
            expected_decode_indices[0],
            new_seed
        )
    );
    let old_version_preview = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 3200,
            end_ms: 3700,
            sample_rate_hz: rate,
            columns: None,
            background: Some(PreviewBackground::Checkerboard),
            inline: None,
        })
        .expect("preview old version lazily");
    assert_eq!(old_version_preview.preview.version_id, version_id);
    assert_eq!(
        old_version_preview.preview.frames[0].pixel_sha256,
        expected_pixel_sha(
            CLIP_WIDTH,
            CLIP_HEIGHT,
            expected_decode_indices[0],
            CLIP_SEED
        )
    );
    let source_after = ws.get_asset(&asset_id);
    assert_eq!(source_after.current_version_id, new_version_id);
    assert_eq!(
        fs::read(ws.root.join("media/clip.mkv")).unwrap(),
        original_clip_bytes
    );

    // Access rules hide the timed asset and cached timed previews from a
    // denied data session.
    let issued = ws
        .admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "hidden-agent".to_string(),
                display_name: None,
            },
            adapter: "test".to_string(),
            client_name: None,
            tier: Some(CapabilityTier::ReadOnly),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue hidden session");
    let mut hidden =
        ApiClient::connect_data(&ws.runtime, issued.token.clone()).expect("connect hidden");
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "hidden-agent".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::AssetIds,
                asset_ids: Some(vec![asset_id.clone()]),
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("set deny rule");
    let hidden_preview = expect_api_error(hidden.previews_timed(&PreviewsTimedParams {
        asset_id: asset_id.clone(),
        version_id: None,
        track_id: None,
        kind: Some(PreviewKind::Filmstrip),
        start_ms: 3200,
        end_ms: 3700,
        sample_rate_hz: rate,
        columns: None,
        background: None,
        inline: None,
    }));
    assert_eq!(hidden_preview.code, ErrorCode::NotFound);
    let hidden_read = expect_api_error(hidden.previews_read(&PreviewReadParams {
        preview_id: manifest.preview_id.clone(),
        max_size: None,
    }));
    assert_eq!(hidden_read.code, ErrorCode::NotFound);
    let hidden_inspect = expect_api_error(hidden.content_inspect(&ContentInspectParams {
        asset_id: asset_id.clone(),
        version_id: None,
        include_units: None,
        units_limit: None,
        units_cursor: None,
    }));
    assert_eq!(hidden_inspect.code, ErrorCode::NotFound);
    ws.stop();
}

// ---------------------------------------------------------------------------
// Audio-only, corrupt media, validation and tool degradation
// ---------------------------------------------------------------------------

#[test]
fn timed_audio_only_corrupt_validation_and_tool_missing() {
    // Tool-missing workspace: arbitrary media stays importable/readable and
    // degrades to tool_missing without external tools on PATH.
    let mut missing = Workspace::start_env(&[("PATH", "/nonexistent-shiori-tools")]);
    let fake_video = b"not a real matroska container".to_vec();
    missing.write("media/clip.mkv", &fake_video);
    let root_id = missing.add_root();
    let plan = missing.plan(vec![item("media/clip.mkv")]);
    assert_eq!(plan.success_count, 1, "{plan:?}");
    let commit = missing.commit_plan(&plan);
    assert_eq!(commit.status, JobStatus::Succeeded, "{commit:?}");
    let JobResult::ImportCommit(commit_result) = commit.result.expect("result") else {
        panic!("expected commit");
    };
    let asset_id = commit_result.items[0].asset_id.clone().unwrap();
    let version_id = commit_result.items[0].version_id.clone().unwrap();
    let inspect = missing
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect tool missing");
    assert_eq!(inspect.capability.asset_class, AssetClass::TimedMedia);
    assert!(inspect.capability.supported);
    assert_eq!(
        inspect.capability.preview_via.as_deref(),
        Some("previews.timed")
    );
    assert_eq!(inspect.profile.parse_state, ContentParseState::ToolMissing);
    assert_eq!(
        inspect.profile.preview_state,
        ContentPreviewState::ToolMissing
    );
    assert!(
        inspect
            .profile
            .warnings
            .iter()
            .any(|warning| warning.code == "tool_missing")
    );
    assert!(inspect.tracks.is_empty());
    for required in ["ffmpeg", "ffprobe"] {
        let tool = inspect
            .profile
            .tools
            .iter()
            .find(|tool| tool.id == required)
            .expect("tool entry");
        assert!(!tool.available);
        assert!(tool.required);
        assert!(tool.version.is_none());
    }
    let formats = missing.admin.content_formats().expect("formats missing");
    let mkv = formats
        .formats
        .iter()
        .find(|format| format.format_id == "mkv")
        .unwrap();
    assert!(
        mkv.tools
            .iter()
            .all(|tool| !tool.available && tool.required),
        "{:?}",
        mkv.tools
    );
    let raw = missing
        .admin
        .content_read(&ContentReadParams {
            asset_id: asset_id.clone(),
            version_id: None,
            file_role: None,
            ordinal: None,
            offset: None,
            max_bytes: None,
        })
        .expect("content read tool missing");
    assert_eq!(raw.mime, "video/x-matroska");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(&raw.data_base64)
            .unwrap(),
        fake_video
    );
    let preview_error = expect_api_error(missing.admin.previews_timed(&PreviewsTimedParams {
        asset_id: asset_id.clone(),
        version_id: None,
        track_id: None,
        kind: Some(PreviewKind::Filmstrip),
        start_ms: 0,
        end_ms: 500,
        sample_rate_hz: Rational::new(24, 1),
        columns: None,
        background: None,
        inline: None,
    }));
    assert_eq!(preview_error.code, ErrorCode::UnsupportedType);
    assert_eq!(preview_error.details["reason"], json!("tool_missing"));
    let source_target = missing._tmp.path().join("tool-source");
    fs::create_dir_all(&source_target).unwrap();
    let source_submit = missing
        .admin
        .assets_export(
            &ExportParams {
                target_dir: source_target.to_string_lossy().into_owned(),
                relative_dir: Some("out".to_string()),
                spec: Some(ExportSpec {
                    mode: Some(ExportMode::SourceFiles),
                    format: Some(ExportFormat::Png),
                    selection: None,
                    timed: None,
                }),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: Some(version_id.clone()),
                }],
            },
            Some("tool-source-export"),
        )
        .expect("submit source export tool missing");
    let source_job = missing.wait_job(&source_submit.job_id);
    assert_eq!(source_job.status, JobStatus::Succeeded, "{source_job:?}");
    assert_eq!(
        fs::read(source_target.join("out/items/0000/source/media/clip.mkv")).unwrap(),
        fake_video
    );
    let timed_export_error = expect_api_error(missing.admin.assets_export(
        &ExportParams {
            target_dir: source_target.to_string_lossy().into_owned(),
            relative_dir: Some("timed".to_string()),
            spec: Some(ExportSpec {
                mode: Some(ExportMode::TimedFrames),
                format: Some(ExportFormat::Png),
                selection: None,
                timed: Some(timed_spec(0, 500, Rational::new(24, 1))),
            }),
            items: vec![ExportItemRequest {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
            }],
        },
        Some("tool-timed-export"),
    ));
    assert_eq!(timed_export_error.code, ErrorCode::UnsupportedType);
    assert_eq!(timed_export_error.details["reason"], json!("tool_missing"));
    let save_error = expect_api_error(missing.admin.assets_save_as(
        &SaveAsParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            selection: Some(SaveAsSelection {
                scope: Some(SelectionScope::Timed),
                sequence: None,
                frame_keys: None,
                timing: None,
                timed: Some(timed_spec(0, 500, Rational::new(24, 1))),
            }),
            placement: Some(Placement {
                path: "/tool-missing".to_string(),
            }),
            metadata: None,
            delivery_id: None,
            delivery_item_index: None,
        },
        None,
    ));
    assert_eq!(save_error.code, ErrorCode::UnsupportedType);
    assert_eq!(save_error.details["reason"], json!("tool_missing"));
    let _ = root_id;
    missing.stop();

    if !require_ffmpeg_or_skip("audio/corrupt media tests") {
        return;
    }
    let mut ws = Workspace::start();
    fs::create_dir_all(ws.root.join("media")).unwrap();
    let wav_path = ws.root.join("media/tone.wav");
    generate_audio_wav(&wav_path);
    ws.write("media/bad.mp4", b"this is not a valid mp4 container");
    ws.write("notes/plain.txt", b"batch isolation note with keyword");
    let root_id = ws.add_root();
    let plan = ws.plan(vec![
        item("media/tone.wav"),
        item("media/bad.mp4"),
        item("notes/plain.txt"),
    ]);
    assert_eq!(plan.success_count, 3, "{plan:?}");
    assert_eq!(plan.failure_count, 0);
    let commit = ws.commit_plan(&plan);
    assert_eq!(commit.status, JobStatus::Succeeded, "{commit:?}");
    let JobResult::ImportCommit(commit_result) = commit.result.expect("result") else {
        panic!("expected commit");
    };
    let ids: Vec<(String, String)> = commit_result
        .items
        .iter()
        .map(|item| {
            (
                item.asset_id.clone().expect("asset"),
                item.version_id.clone().expect("version"),
            )
        })
        .collect();
    let (audio_asset, audio_version) = ids[0].clone();
    let (bad_asset, bad_version) = ids[1].clone();
    let (text_asset, _) = ids[2].clone();

    // Pure audio: parsed track, partial preview, explicit no_video_track.
    let audio_asset_view = ws.get_asset(&audio_asset);
    assert_eq!(audio_asset_view.asset_class, AssetClass::TimedMedia);
    let audio_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: audio_asset.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect audio");
    assert_eq!(audio_inspect.capability.format_id, "wav");
    assert_eq!(audio_inspect.profile.parse_state, ContentParseState::Parsed);
    assert_eq!(
        audio_inspect.profile.preview_state,
        ContentPreviewState::Partial
    );
    assert_eq!(audio_inspect.tracks.len(), 1);
    assert_eq!(audio_inspect.tracks[0].track_id, "a0");
    assert_eq!(audio_inspect.tracks[0].kind, TimedTrackKind::Audio);
    assert_eq!(audio_inspect.tracks[0].codec, "pcm_s16le");
    assert!(
        audio_inspect
            .profile
            .warnings
            .iter()
            .any(|warning| warning.code == "no_video_track")
    );
    let audio_preview = ws
        .admin
        .content_preview(&ContentPreviewParams {
            asset_id: audio_asset.clone(),
            version_id: None,
            unit_id: None,
            page: None,
            time_ms: None,
            max_chars: None,
            limit: None,
            ..Default::default()
        })
        .expect("content preview audio");
    assert_eq!(audio_preview.kind, ContentPreviewKind::TimedTimeline);
    assert_eq!(audio_preview.timed.as_ref().unwrap().tracks.len(), 1);
    let audio_timed_error = expect_api_error(ws.admin.previews_timed(&PreviewsTimedParams {
        asset_id: audio_asset.clone(),
        version_id: None,
        track_id: None,
        kind: Some(PreviewKind::Filmstrip),
        start_ms: 0,
        end_ms: 500,
        sample_rate_hz: Rational::new(24, 1),
        columns: None,
        background: None,
        inline: None,
    }));
    assert_eq!(audio_timed_error.code, ErrorCode::UnsupportedType);
    assert_eq!(audio_timed_error.details["reason"], json!("no_video_track"));
    let audio_export_target = ws._tmp.path().join("audio-export-target");
    fs::create_dir_all(&audio_export_target).unwrap();
    let audio_export_error = expect_api_error(ws.admin.assets_export(
        &ExportParams {
            target_dir: audio_export_target.to_string_lossy().into_owned(),
            relative_dir: Some("audio-export".to_string()),
            spec: Some(ExportSpec {
                mode: Some(ExportMode::TimedFrames),
                format: Some(ExportFormat::Png),
                selection: None,
                timed: Some(timed_spec(0, 500, Rational::new(24, 1))),
            }),
            items: vec![ExportItemRequest {
                asset_id: audio_asset.clone(),
                version_id: Some(audio_version.clone()),
            }],
        },
        None,
    ));
    assert_eq!(audio_export_error.code, ErrorCode::UnsupportedType);
    assert_eq!(
        audio_export_error.details["reason"],
        json!("no_video_track")
    );
    let audio_save_error = expect_api_error(ws.admin.assets_save_as(
        &SaveAsParams {
            asset_id: audio_asset.clone(),
            version_id: Some(audio_version.clone()),
            selection: Some(SaveAsSelection {
                scope: Some(SelectionScope::Timed),
                sequence: None,
                frame_keys: None,
                timing: None,
                timed: Some(timed_spec(0, 500, Rational::new(24, 1))),
            }),
            placement: Some(Placement {
                path: "/audio".to_string(),
            }),
            metadata: None,
            delivery_id: None,
            delivery_item_index: None,
        },
        None,
    ));
    assert_eq!(audio_save_error.code, ErrorCode::UnsupportedType);
    assert_eq!(audio_save_error.details["reason"], json!("no_video_track"));

    // Corrupt timed container yields a failed probe profile while staying
    // readable/exportable and isolated from the rest of the batch.
    let bad_view = ws.get_asset(&bad_asset);
    assert_eq!(bad_view.asset_class, AssetClass::TimedMedia);
    let bad_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: bad_asset.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect corrupt");
    assert_eq!(bad_inspect.capability.format_id, "mp4");
    assert_eq!(bad_inspect.profile.parse_state, ContentParseState::Failed);
    assert_eq!(
        bad_inspect.profile.preview_state,
        ContentPreviewState::Failed
    );
    assert!(
        bad_inspect
            .profile
            .warnings
            .iter()
            .any(|warning| warning.code == "timed_probe_failed")
    );
    assert!(bad_inspect.tracks.is_empty());
    let bad_raw = ws
        .admin
        .content_read(&ContentReadParams {
            asset_id: bad_asset.clone(),
            version_id: None,
            file_role: None,
            ordinal: None,
            offset: None,
            max_bytes: None,
        })
        .expect("read corrupt source");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(&bad_raw.data_base64)
            .unwrap(),
        b"this is not a valid mp4 container"
    );
    let bad_preview = expect_api_error(ws.admin.previews_timed(&PreviewsTimedParams {
        asset_id: bad_asset.clone(),
        version_id: None,
        track_id: None,
        kind: Some(PreviewKind::Filmstrip),
        start_ms: 0,
        end_ms: 500,
        sample_rate_hz: Rational::new(24, 1),
        columns: None,
        background: None,
        inline: None,
    }));
    assert_eq!(bad_preview.code, ErrorCode::InvalidRequest);
    assert_eq!(bad_preview.details["reason"], json!("invalid_timed_media"));
    let bad_export_target = ws._tmp.path().join("bad-source-export");
    fs::create_dir_all(&bad_export_target).unwrap();
    let bad_export = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: bad_export_target.to_string_lossy().into_owned(),
                relative_dir: Some("out".to_string()),
                spec: Some(ExportSpec {
                    mode: Some(ExportMode::SourceFiles),
                    format: Some(ExportFormat::Png),
                    selection: None,
                    timed: None,
                }),
                items: vec![ExportItemRequest {
                    asset_id: bad_asset.clone(),
                    version_id: Some(bad_version.clone()),
                }],
            },
            Some("bad-source-export"),
        )
        .expect("submit bad source export");
    let bad_export_job = ws.wait_job(&bad_export.job_id);
    assert_eq!(
        bad_export_job.status,
        JobStatus::Succeeded,
        "{bad_export_job:?}"
    );
    assert_eq!(
        fs::read(bad_export_target.join("out/items/0000/source/media/bad.mp4")).unwrap(),
        b"this is not a valid mp4 container"
    );
    let bad_timed_export = expect_api_error(ws.admin.assets_export(
        &ExportParams {
            target_dir: bad_export_target.to_string_lossy().into_owned(),
            relative_dir: Some("timed".to_string()),
            spec: Some(ExportSpec {
                mode: Some(ExportMode::TimedFrames),
                format: Some(ExportFormat::Png),
                selection: None,
                timed: Some(timed_spec(0, 500, Rational::new(24, 1))),
            }),
            items: vec![ExportItemRequest {
                asset_id: bad_asset.clone(),
                version_id: Some(bad_version.clone()),
            }],
        },
        None,
    ));
    assert_eq!(bad_timed_export.code, ErrorCode::InvalidRequest);
    assert_eq!(
        bad_timed_export.details["reason"],
        json!("invalid_timed_media")
    );

    // Same batch text asset is unaffected.
    let text_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: text_asset.clone(),
            version_id: None,
            include_units: Some(true),
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect batch text");
    assert_eq!(text_inspect.profile.parse_state, ContentParseState::Parsed);
    assert!(text_inspect.units_summary.total > 0);
    assert_eq!(ws.add_root(), root_id);
    ws.stop();
}

// ---------------------------------------------------------------------------
// Cancellation cleanup for timed export and timed save-as
// ---------------------------------------------------------------------------

#[test]
fn timed_export_and_save_as_cancel_cleanup() {
    if !require_ffmpeg_or_skip("timed cancel test") {
        return;
    }
    let gate_tmp = tempfile::tempdir().expect("gate tempdir");
    let gate_dir = gate_tmp.path().join("export-gate");
    let gate_env = gate_dir.to_string_lossy().into_owned();
    let mut ws = Workspace::start_env(&[
        ("SHIORI_TEST_EXPORT_STAGE_GATE_DIR", gate_env.as_str()),
        ("SHIORI_TEST_BLOB_STAGING_DELAY_MS", "200"),
    ]);
    fs::create_dir_all(ws.root.join("media")).unwrap();
    let clip_path = ws.root.join("media/clip.mkv");
    generate_clip(&clip_path, CLIP_FRAMES, CLIP_SEED);
    let (asset_id, version_id) = ws.import_one("media/clip.mkv");
    let rate = Rational::new(24, 1);
    let spec = timed_spec(3200, 3700, rate);
    let export_target = ws._tmp.path().join("cancel-export");
    fs::create_dir_all(&export_target).unwrap();
    let submit = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: export_target.to_string_lossy().into_owned(),
                relative_dir: Some("out".to_string()),
                spec: Some(ExportSpec {
                    mode: Some(ExportMode::TimedFrames),
                    format: Some(ExportFormat::Png),
                    selection: None,
                    timed: Some(spec.clone()),
                }),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: Some(version_id.clone()),
                }],
            },
            Some("cancel-timed-export"),
        )
        .expect("submit cancel export");
    ws.wait_job_status(&submit.job_id, JobStatus::Running);
    ws.admin
        .jobs_cancel(&CancelJobParams {
            job_id: submit.job_id.clone(),
            reason: Some("cancel timed export".to_string()),
        })
        .expect("cancel export job");
    let export_gate = gate_dir.join(&submit.job_id);
    fs::create_dir_all(&export_gate).expect("create export gate dir");
    fs::write(export_gate.join("release-1"), b"release").expect("release export gate");
    let job = ws.wait_job(&submit.job_id);
    assert_eq!(job.status, JobStatus::Cancelled, "{job:?}");
    let delivery = ws
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id.clone(),
            include_manifest: None,
        })
        .expect("cancelled delivery");
    assert_eq!(delivery.delivery.status, DeliveryStatus::Failed);
    assert_eq!(
        delivery.delivery.error.as_ref().unwrap().details["reason"],
        json!("job_cancelled")
    );
    assert!(!export_target.join("out").exists());
    assert!(
        !export_target
            .join(format!(".shiori-export-{}.tmp", submit.delivery_id))
            .exists()
    );
    assert!(
        !ws.library
            .join("derived/jobs/export")
            .join(&submit.job_id)
            .exists()
    );

    // Cancelled timed save-as leaves no asset/version and cleans job staging.
    let save_submit = ws
        .admin
        .assets_save_as(
            &SaveAsParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                selection: Some(SaveAsSelection {
                    scope: Some(SelectionScope::Timed),
                    sequence: None,
                    frame_keys: None,
                    timing: None,
                    timed: Some(spec),
                }),
                placement: Some(Placement {
                    path: "/cancelled-timed".to_string(),
                }),
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            Some("cancel-timed-save-as"),
        )
        .expect("submit cancel save-as");
    ws.wait_job_status(&save_submit.job_id, JobStatus::Running);
    ws.admin
        .jobs_cancel(&CancelJobParams {
            job_id: save_submit.job_id.clone(),
            reason: Some("cancel timed save-as".to_string()),
        })
        .expect("cancel save-as job");
    let save_job = ws.wait_job(&save_submit.job_id);
    assert_eq!(save_job.status, JobStatus::Cancelled, "{save_job:?}");
    let db = Connection::open(ws.library.join("catalog.db")).unwrap();
    let asset_count: i64 = db
        .query_row("SELECT COUNT(*) FROM assets", [], |row| row.get(0))
        .unwrap();
    assert_eq!(asset_count, 1);
    let placed_count: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM assets WHERE placement_path = '/cancelled-timed'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(placed_count, 0);
    assert!(
        !ws.library
            .join("derived/jobs/save_as")
            .join(&save_submit.job_id)
            .exists()
    );
    ws.stop();
}

#[test]
fn timed_restore_clears_derived_and_rebuilds_track_and_preview() {
    if !require_ffmpeg_or_skip("timed restore test") {
        return;
    }
    let mut ws = Workspace::start();
    fs::create_dir_all(ws.root.join("media")).unwrap();
    let clip_path = ws.root.join("media/clip.mkv");
    generate_clip(&clip_path, CLIP_FRAMES, CLIP_SEED);
    let (asset_id, version_id) = ws.import_one("media/clip.mkv");
    let rate = Rational::new(24, 1);
    let preview = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: None,
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 0,
            end_ms: 500,
            sample_rate_hz: rate,
            columns: None,
            background: Some(PreviewBackground::Checkerboard),
            inline: None,
        })
        .expect("preview before backup");
    assert_eq!(preview.preview.frames.len(), 12);
    let unique_extracted: std::collections::BTreeSet<u32> = preview
        .preview
        .frames
        .iter()
        .filter_map(|frame| frame.decode_index)
        .collect();
    {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        let frames: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM media_frames WHERE version_id = ?1 AND pixel_sha256 IS NOT NULL",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            frames as usize >= unique_extracted.len(),
            "preview extraction and media index sampling persist frame digests"
        );
    }

    let backup_dir = ws._tmp.path().join("backup-timed");
    let backup = ws
        .admin
        .admin_backup_create(
            &BackupCreateParams {
                destination: backup_dir.to_string_lossy().into_owned(),
            },
            Some("backup-timed"),
        )
        .expect("backup timed");
    let restore_target = ws._tmp.path().join("restored-timed-library");
    let restore = ws
        .admin
        .admin_backup_restore(
            &BackupRestoreParams {
                backup_path: backup.path.clone(),
                target_path: restore_target.to_string_lossy().into_owned(),
                expected_snapshot_sha256: Some(backup.snapshot_sha256.clone()),
            },
            Some("restore-timed"),
        )
        .expect("restore timed");
    assert!(restore.derived_cleared);
    ws.stop();
    {
        let db = Connection::open(restore_target.join("catalog.db")).unwrap();
        for table in [
            "timed_tracks",
            "media_frames",
            "media_checkpoints",
            "content_profiles",
        ] {
            let count: i64 = db
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, 0, "restore should clear {table}");
        }
    }
    let restore_runtime = ws._tmp.path().join("restored-timed-runtime");
    let restore_log = ws._tmp.path().join("restored-timed-core.log");
    let (proc, mut restored_admin) = CoreProc::start(
        &restore_target,
        &restore_runtime,
        &restore_log,
        &[("SHIORI_ALLOW_TEST_FAULTS", "1")],
    );
    let inspect = restored_admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect after restore");
    assert_eq!(inspect.profile.parse_state, ContentParseState::Parsed);
    assert_eq!(inspect.tracks.len(), 1);
    assert_eq!(inspect.tracks[0].track_id, "v0");
    assert!(inspect.tracks[0].width == Some(CLIP_WIDTH));
    {
        let db = Connection::open(restore_target.join("catalog.db")).unwrap();
        let frames: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM media_frames WHERE version_id = ?1",
                params![version_id],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            frames >= 90,
            "lazy rebuild should restore frame rows: {frames}"
        );
    }
    let rebuilt = restored_admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: None,
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 3200,
            end_ms: 3700,
            sample_rate_hz: rate,
            columns: None,
            background: Some(PreviewBackground::Checkerboard),
            inline: None,
        })
        .expect("preview after restore");
    assert_eq!(rebuilt.preview.frames.len(), 12);
    let read = restored_admin
        .previews_read(&PreviewReadParams {
            preview_id: rebuilt.preview.preview_id.clone(),
            max_size: None,
        })
        .expect("read rebuilt preview");
    assert_eq!(read.mime, "image/png");
    proc.stop();
}

// ---------------------------------------------------------------------------
// Phase 5.2A review regression tests
// ---------------------------------------------------------------------------

fn tool_executable(name: &str) -> Option<PathBuf> {
    let file_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join(&file_name))
            .find(|candidate| candidate.is_file())
    })
}

fn restricted_tool_dir(base: &Path, tools: &[&str]) -> PathBuf {
    let dir = base.join(format!("tools-{}", tools.join("-")));
    fs::create_dir_all(&dir).unwrap();
    for tool in tools {
        let source = tool_executable(tool).unwrap_or_else(|| panic!("missing tool {tool}"));
        let destination = dir.join(source.file_name().unwrap());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&source, &destination).unwrap();
        }
        #[cfg(not(unix))]
        {
            fs::copy(&source, &destination).unwrap();
        }
    }
    dir
}

fn set_workspace_path(ws: &mut Workspace, path: &str) {
    ws.envs.retain(|(key, _)| key != "PATH");
    ws.envs.push(("PATH".to_string(), path.to_string()));
}

fn generate_audio_with_attached_pic(workspace: &Workspace, relative: &str) {
    let output = workspace.root.join(relative);
    fs::create_dir_all(output.parent().unwrap()).unwrap();
    let cover = workspace._tmp.path().join("cover.png");
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=16x16:d=0.1",
            "-frames:v",
            "1",
        ])
        .arg(&cover)
        .status()
        .expect("run ffmpeg cover");
    assert!(status.success(), "ffmpeg failed to encode cover");
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=8000:duration=0.5",
            "-i",
        ])
        .arg(&cover)
        .args([
            "-map",
            "0:a",
            "-map",
            "1:v",
            "-c:a",
            "aac",
            "-c:v",
            "png",
            "-disposition:v",
            "attached_pic",
        ])
        .arg(&output)
        .status()
        .expect("run ffmpeg cover audio");
    assert!(status.success(), "ffmpeg failed to encode m4a with cover");
}

#[test]
fn timed_missing_ffmpeg_degrades_and_profile_recovers() {
    if !require_ffmpeg_or_skip("missing ffmpeg degradation/recovery") {
        return;
    }
    let mut ws = Workspace::start();
    fs::create_dir_all(ws.root.join("media")).unwrap();
    generate_clip(&ws.root.join("media/clip.mkv"), CLIP_FRAMES, CLIP_SEED);
    let ffprobe_dir = restricted_tool_dir(&ws._tmp.path().join("tool-path"), &["ffprobe"]);
    ws.stop();
    set_workspace_path(&mut ws, &ffprobe_dir.to_string_lossy());
    ws.restart();
    let (asset_id, version_id) = ws.import_one("media/clip.mkv");
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect ffmpeg-missing profile");
    assert_eq!(inspect.capability.asset_class, AssetClass::TimedMedia);
    assert_eq!(inspect.profile.parse_state, ContentParseState::ToolMissing);
    assert_eq!(
        inspect.profile.preview_state,
        ContentPreviewState::ToolMissing
    );
    assert_eq!(inspect.tracks.len(), 1);
    assert_eq!(inspect.tracks[0].kind, TimedTrackKind::Video);
    assert_eq!(inspect.tracks[0].width, Some(CLIP_WIDTH));
    assert!(inspect.profile.warnings.iter().any(|warning| {
        warning.code == "tool_missing" && warning.details.get("tool") == Some(&json!("ffmpeg"))
    }));
    let ffmpeg_tool = inspect
        .profile
        .tools
        .iter()
        .find(|tool| tool.id == "ffmpeg")
        .expect("ffmpeg tool entry");
    assert!(!ffmpeg_tool.available);
    let ffprobe_tool = inspect
        .profile
        .tools
        .iter()
        .find(|tool| tool.id == "ffprobe")
        .expect("ffprobe tool entry");
    assert!(ffprobe_tool.available);
    let preview_error = expect_api_error(ws.admin.previews_timed(&PreviewsTimedParams {
        asset_id: asset_id.clone(),
        version_id: Some(version_id.clone()),
        track_id: None,
        kind: Some(PreviewKind::Filmstrip),
        start_ms: 0,
        end_ms: 500,
        sample_rate_hz: Rational::new(24, 1),
        columns: None,
        background: None,
        inline: None,
    }));
    assert_eq!(preview_error.code, ErrorCode::UnsupportedType);
    assert_eq!(preview_error.details["reason"], json!("tool_missing"));
    assert_eq!(preview_error.details["tool"], json!("ffmpeg"));
    let export_target = ws._tmp.path().join("ffmpeg-missing-export");
    fs::create_dir_all(&export_target).unwrap();
    let export_error = expect_api_error(ws.admin.assets_export(
        &ExportParams {
            target_dir: export_target.to_string_lossy().into_owned(),
            relative_dir: Some("out".to_string()),
            spec: Some(ExportSpec {
                mode: Some(ExportMode::TimedFrames),
                format: Some(ExportFormat::Png),
                selection: None,
                timed: Some(timed_spec(0, 500, Rational::new(24, 1))),
            }),
            items: vec![ExportItemRequest {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
            }],
        },
        None,
    ));
    assert_eq!(export_error.code, ErrorCode::UnsupportedType);
    assert_eq!(export_error.details["reason"], json!("tool_missing"));
    assert_eq!(export_error.details["tool"], json!("ffmpeg"));
    let save_error = expect_api_error(ws.admin.assets_save_as(
        &SaveAsParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            selection: Some(SaveAsSelection {
                scope: Some(SelectionScope::Timed),
                sequence: None,
                frame_keys: None,
                timing: None,
                timed: Some(timed_spec(0, 500, Rational::new(24, 1))),
            }),
            placement: Some(Placement {
                path: "/missing-ffmpeg-save".to_string(),
            }),
            metadata: None,
            delivery_id: None,
            delivery_item_index: None,
        },
        None,
    ));
    assert_eq!(save_error.code, ErrorCode::UnsupportedType);
    assert_eq!(save_error.details["reason"], json!("tool_missing"));
    assert_eq!(save_error.details["tool"], json!("ffmpeg"));

    // Installing the missing tool lets the derived profile recover on read.
    ws.stop();
    let normal_path = std::env::var("PATH").expect("test PATH");
    set_workspace_path(&mut ws, &normal_path);
    ws.restart();
    let recovered = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect recovered profile");
    assert_eq!(recovered.profile.parse_state, ContentParseState::Parsed);
    assert_eq!(recovered.profile.preview_state, ContentPreviewState::Ready);
    assert_eq!(recovered.tracks.len(), 1);
    assert!(recovered.tracks[0].width == Some(CLIP_WIDTH));
    assert!(
        !recovered
            .profile
            .warnings
            .iter()
            .any(|warning| warning.code == "tool_missing")
    );
    for tool_id in ["ffmpeg", "ffprobe"] {
        let tool = recovered
            .profile
            .tools
            .iter()
            .find(|tool| tool.id == tool_id)
            .expect("tool entry");
        assert!(tool.available, "{tool:?}");
        assert!(tool.version.is_some(), "{tool:?}");
    }
    let preview = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id,
            version_id: Some(version_id),
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 0,
            end_ms: 500,
            sample_rate_hz: Rational::new(24, 1),
            columns: None,
            background: None,
            inline: None,
        })
        .expect("timed preview after tool recovery");
    assert_eq!(preview.preview.frames.len(), 12);
    ws.stop();
}

#[test]
fn timed_audio_with_attached_pic_has_no_video_track() {
    if !require_ffmpeg_or_skip("attached_pic audio") {
        return;
    }
    let mut ws = Workspace::start();
    generate_audio_with_attached_pic(&ws, "media/cover.m4a");
    let (asset_id, version_id) = ws.import_one("media/cover.m4a");
    let asset = ws.get_asset(&asset_id);
    assert_eq!(asset.asset_class, AssetClass::TimedMedia);
    assert_eq!(asset.version.file_refs[0].mime, "audio/mp4");
    let inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: asset_id.clone(),
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect cover audio");
    assert_eq!(inspect.capability.format_id, "m4a");
    assert_eq!(inspect.profile.parse_state, ContentParseState::Parsed);
    assert_eq!(inspect.profile.preview_state, ContentPreviewState::Partial);
    assert_eq!(inspect.tracks.len(), 1);
    assert_eq!(inspect.tracks[0].track_id, "a0");
    assert_eq!(inspect.tracks[0].kind, TimedTrackKind::Audio);
    assert!(
        inspect
            .profile
            .warnings
            .iter()
            .any(|warning| warning.code == "no_video_track")
    );
    assert_eq!(inspect.profile.statistics["video_track_count"], json!(0));
    assert_eq!(inspect.profile.statistics["frame_count"], json!(0));
    let preview_error = expect_api_error(ws.admin.previews_timed(&PreviewsTimedParams {
        asset_id: asset_id.clone(),
        version_id: None,
        track_id: None,
        kind: Some(PreviewKind::Filmstrip),
        start_ms: 0,
        end_ms: 500,
        sample_rate_hz: Rational::new(24, 1),
        columns: None,
        background: None,
        inline: None,
    }));
    assert_eq!(preview_error.code, ErrorCode::UnsupportedType);
    assert_eq!(preview_error.details["reason"], json!("no_video_track"));
    let export_target = ws._tmp.path().join("cover-export");
    fs::create_dir_all(&export_target).unwrap();
    let export_error = expect_api_error(ws.admin.assets_export(
        &ExportParams {
            target_dir: export_target.to_string_lossy().into_owned(),
            relative_dir: Some("out".to_string()),
            spec: Some(ExportSpec {
                mode: Some(ExportMode::TimedFrames),
                format: Some(ExportFormat::Png),
                selection: None,
                timed: Some(timed_spec(0, 500, Rational::new(24, 1))),
            }),
            items: vec![ExportItemRequest {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
            }],
        },
        None,
    ));
    assert_eq!(export_error.code, ErrorCode::UnsupportedType);
    assert_eq!(export_error.details["reason"], json!("no_video_track"));
    let save_error = expect_api_error(ws.admin.assets_save_as(
        &SaveAsParams {
            asset_id,
            version_id: Some(version_id),
            selection: Some(SaveAsSelection {
                scope: Some(SelectionScope::Timed),
                sequence: None,
                frame_keys: None,
                timing: None,
                timed: Some(timed_spec(0, 500, Rational::new(24, 1))),
            }),
            placement: Some(Placement {
                path: "/cover-save".to_string(),
            }),
            metadata: None,
            delivery_id: None,
            delivery_item_index: None,
        },
        None,
    ));
    assert_eq!(save_error.code, ErrorCode::UnsupportedType);
    assert_eq!(save_error.details["reason"], json!("no_video_track"));
    ws.stop();
}

#[test]
fn timed_restore_version_preserves_timed_media_class() {
    if !require_ffmpeg_or_skip("restore_version timed class") {
        return;
    }
    let mut ws = Workspace::start();
    fs::create_dir_all(ws.root.join("media")).unwrap();
    generate_clip(&ws.root.join("media/clip.mkv"), CLIP_FRAMES, CLIP_SEED);
    let (asset_id, timed_version) = ws.import_one("media/clip.mkv");
    ws.write("docs/note.txt", b"replacement text for timed asset");
    let root_id = ws.add_root();
    let replaced = ws
        .admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: asset_id.clone(),
                expected_version: timed_version.clone(),
                root_id: Some(root_id),
                upload_id: None,
                source: "docs/note.txt".to_string(),
                files: None,
                frame_structure: None,
                reuse_frame_structure: None,
                dry_run: None,
            },
            Some("replace-timed-with-doc"),
        )
        .expect("replace timed with document");
    assert!(replaced.applied);
    let doc_version = replaced.new_version_id.clone().expect("doc version");
    assert_eq!(ws.get_asset(&asset_id).asset_class, AssetClass::Document);
    let historical_preview = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: Some(timed_version.clone()),
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 3200,
            end_ms: 3700,
            sample_rate_hz: Rational::new(24, 1),
            columns: None,
            background: None,
            inline: None,
        })
        .expect("historical timed version preview after class-changing replace");
    assert_eq!(historical_preview.preview.frames.len(), 12);
    let dry_run = ws
        .admin
        .assets_restore_version(
            &RestoreVersionParams {
                asset_id: asset_id.clone(),
                expected_version: doc_version.clone(),
                version_id: timed_version.clone(),
                dry_run: Some(true),
            },
            None,
        )
        .expect("dry run restore timed");
    assert_eq!(dry_run.status, RestoreVersionStatus::WouldRestore);
    let plan = dry_run.plan.as_ref().expect("restore plan");
    assert_eq!(plan.asset_class, AssetClass::TimedMedia);
    let restored = ws
        .admin
        .assets_restore_version(
            &RestoreVersionParams {
                asset_id: asset_id.clone(),
                expected_version: doc_version,
                version_id: timed_version,
                dry_run: None,
            },
            Some("restore-timed-version"),
        )
        .expect("restore timed version");
    assert!(restored.applied);
    assert_eq!(ws.get_asset(&asset_id).asset_class, AssetClass::TimedMedia);
    let preview = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: Some(restored.current_version_id.clone()),
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 3200,
            end_ms: 3700,
            sample_rate_hz: Rational::new(24, 1),
            columns: None,
            background: None,
            inline: None,
        })
        .expect("timed preview after restore_version");
    assert_eq!(preview.preview.frames.len(), 12);
    let target = ws._tmp.path().join("restored-timed-export");
    fs::create_dir_all(&target).unwrap();
    let submit = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: target.to_string_lossy().into_owned(),
                relative_dir: Some("out".to_string()),
                spec: Some(ExportSpec {
                    mode: Some(ExportMode::TimedFrames),
                    format: Some(ExportFormat::Png),
                    selection: None,
                    timed: Some(timed_spec(3200, 3700, Rational::new(24, 1))),
                }),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: Some(restored.current_version_id.clone()),
                }],
            },
            Some("restored-timed-export"),
        )
        .expect("submit timed export after restore");
    assert_eq!(submit.items[0].asset_class, AssetClass::TimedMedia);
    let job = ws.wait_job(&submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    ws.stop();
}

#[test]
fn timed_unknown_extension_magic_mime_and_deferred_draft_plan() {
    if !require_ffmpeg_or_skip("unknown extension magic mime") {
        return;
    }
    let mut ws = Workspace::start();
    fs::create_dir_all(ws.root.join("media")).unwrap();
    let clip_source = ws._tmp.path().join("clip.mkv");
    generate_clip(&clip_source, CLIP_FRAMES, CLIP_SEED);
    fs::copy(&clip_source, ws.root.join("media/clip.bin")).unwrap();
    let wav_source = ws._tmp.path().join("tone.wav");
    generate_audio_wav(&wav_source);
    fs::copy(&wav_source, ws.root.join("media/tone.bin")).unwrap();
    let plan = ws.plan(vec![item("media/clip.bin"), item("media/tone.bin")]);
    assert_eq!(plan.success_count, 2, "{plan:?}");
    let plan_json: String = {
        let db = Connection::open(ws.library.join("catalog.db")).unwrap();
        db.query_row(
            "SELECT plan_json FROM import_drafts WHERE draft_id = ?1",
            params![plan.draft_id],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert!(
        !plan_json.contains("media_frames"),
        "timed draft plan embeds frames"
    );
    assert!(plan_json.contains("\"content_deferred\":true"));
    assert!(plan_json.len() < 16_384, "draft plan is unexpectedly large");
    let commit = ws.commit_plan(&plan);
    assert_eq!(commit.status, JobStatus::Succeeded, "{commit:?}");
    let JobResult::ImportCommit(commit) = commit.result.expect("commit result") else {
        panic!("expected import commit");
    };
    let clip_id = commit.items[0].asset_id.clone().unwrap();
    let tone_id = commit.items[1].asset_id.clone().unwrap();
    let clip = ws.get_asset(&clip_id);
    assert_eq!(clip.asset_class, AssetClass::TimedMedia);
    assert_eq!(clip.version.file_refs[0].mime, "video/x-matroska");
    let tone = ws.get_asset(&tone_id);
    assert_eq!(tone.asset_class, AssetClass::TimedMedia);
    assert_eq!(tone.version.file_refs[0].mime, "audio/wav");
    let clip_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: clip_id,
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect magic mkv");
    assert_eq!(clip_inspect.capability.format_id, "mkv");
    assert_eq!(clip_inspect.profile.parse_state, ContentParseState::Parsed);
    assert_eq!(clip_inspect.tracks.len(), 1);
    assert_eq!(clip_inspect.tracks[0].kind, TimedTrackKind::Video);
    let tone_inspect = ws
        .admin
        .content_inspect(&ContentInspectParams {
            asset_id: tone_id,
            version_id: None,
            include_units: None,
            units_limit: None,
            units_cursor: None,
        })
        .expect("inspect magic wav");
    assert_eq!(tone_inspect.capability.format_id, "wav");
    assert_eq!(tone_inspect.tracks.len(), 1);
    assert_eq!(tone_inspect.tracks[0].kind, TimedTrackKind::Audio);
    ws.stop();
}

#[test]
fn timed_preview_multi_frame_budget_and_single_frame_limits() {
    use shiori_core::preview::processor::{
        FrameLayoutInput, LayoutParams, LayoutRequest, PREVIEW_MULTI_MAX_DIMENSION,
        PREVIEW_MULTI_MAX_PIXELS, PREVIEW_SINGLE_MAX_DIMENSION, PREVIEW_SINGLE_MAX_PIXELS,
        compute_layout_for_preview, preview_output_limits,
    };
    assert_eq!(
        preview_output_limits(1),
        (PREVIEW_SINGLE_MAX_DIMENSION, PREVIEW_SINGLE_MAX_PIXELS)
    );
    assert_eq!(
        preview_output_limits(2),
        (PREVIEW_MULTI_MAX_DIMENSION, PREVIEW_MULTI_MAX_PIXELS)
    );
    let frames_1080p = |count: usize| -> Vec<FrameLayoutInput> {
        (0..count)
            .map(|index| FrameLayoutInput {
                frame_key: format!("s{index:02}"),
                empty: false,
                source_rect: Rect {
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                },
                display_size: Size {
                    width: 1920,
                    height: 1080,
                },
            })
            .collect()
    };
    let filmstrip = compute_layout_for_preview(
        LayoutParams::default(),
        &LayoutRequest {
            kind: PreviewKind::Filmstrip,
            background: PreviewBackground::Checkerboard,
            columns: 12,
            frames: frames_1080p(12),
        },
    )
    .expect("12-frame 1080p filmstrip layout");
    assert_eq!(filmstrip.width, 23_144);
    assert_eq!(filmstrip.height, 1_112);
    assert!((filmstrip.width as u64) * (filmstrip.height as u64) <= PREVIEW_MULTI_MAX_PIXELS);
    let contact = compute_layout_for_preview(
        LayoutParams::default(),
        &LayoutRequest {
            kind: PreviewKind::ContactSheet,
            background: PreviewBackground::Checkerboard,
            columns: 4,
            frames: frames_1080p(12),
        },
    )
    .expect("12-frame 1080p contact sheet layout");
    assert_eq!(contact.width, 7_720);
    assert_eq!(contact.height, 3_320);
    let oversized = compute_layout_for_preview(
        LayoutParams::default(),
        &LayoutRequest {
            kind: PreviewKind::Filmstrip,
            background: PreviewBackground::Checkerboard,
            columns: 32,
            frames: frames_1080p(32),
        },
    )
    .expect_err("32-frame 1080p filmstrip exceeds budget");
    assert_eq!(oversized.details["reason"], json!("pixel_limit_exceeded"));
    let single_oversized = compute_layout_for_preview(
        LayoutParams::default(),
        &LayoutRequest {
            kind: PreviewKind::Frame,
            background: PreviewBackground::Checkerboard,
            columns: 1,
            frames: vec![FrameLayoutInput {
                frame_key: "f00".to_string(),
                empty: false,
                source_rect: Rect {
                    x: 0,
                    y: 0,
                    width: 9000,
                    height: 1,
                },
                display_size: Size {
                    width: 9000,
                    height: 1,
                },
            }],
        },
    )
    .expect_err("single-frame preview keeps strict dimension limit");
    assert_eq!(
        single_oversized.details["reason"],
        json!("pixel_limit_exceeded")
    );
    let full_source_frame = compute_layout_for_preview(
        LayoutParams::default(),
        &LayoutRequest {
            kind: PreviewKind::Frame,
            background: PreviewBackground::Checkerboard,
            columns: 1,
            frames: vec![FrameLayoutInput {
                frame_key: "f00".to_string(),
                empty: false,
                source_rect: Rect {
                    x: 0,
                    y: 0,
                    width: 8192,
                    height: 8192,
                },
                display_size: Size {
                    width: 8192,
                    height: 8192,
                },
            }],
        },
    )
    .expect("source at the pixel cap still fits layout margin and label");
    assert_eq!(full_source_frame.width, 8208);
    assert_eq!(full_source_frame.height, 8224);
}

#[test]
fn save_as_timed_selection_errors_and_source_export_asset_class() {
    if !require_ffmpeg_or_skip("save-as timed error matrix") {
        return;
    }
    let mut ws = Workspace::start();
    fs::create_dir_all(ws.root.join("media")).unwrap();
    generate_clip(&ws.root.join("media/clip.mkv"), CLIP_FRAMES, CLIP_SEED);
    let (timed_id, timed_version) = ws.import_one("media/clip.mkv");
    ws.write("docs/note.txt", b"plain source document");
    let plan = ws.plan(vec![item("docs/note.txt")]);
    assert_eq!(plan.success_count, 1);
    let commit = ws.commit_plan(&plan);
    assert_eq!(commit.status, JobStatus::Succeeded, "{commit:?}");
    let JobResult::ImportCommit(commit) = commit.result.expect("result") else {
        panic!("expected import commit");
    };
    let text_id = commit.items[0].asset_id.clone().unwrap();
    let spec = timed_spec(0, 500, Rational::new(24, 1));
    let save_params = |asset_id: &str,
                       version_id: Option<&str>,
                       selection: Option<SaveAsSelection>,
                       path: &str| SaveAsParams {
        asset_id: asset_id.to_string(),
        version_id: version_id.map(str::to_string),
        selection,
        placement: Some(Placement {
            path: path.to_string(),
        }),
        metadata: None,
        delivery_id: None,
        delivery_item_index: None,
    };

    let required = expect_api_error(ws.admin.assets_save_as(
        &save_params(&timed_id, Some(&timed_version), None, "/err-required"),
        None,
    ));
    assert_eq!(required.code, ErrorCode::InvalidRequest);
    assert_eq!(required.details["field"], json!("selection.scope"));
    assert_eq!(
        required.details["reason"],
        json!("timed_selection_required")
    );

    let required_with_timed = expect_api_error(ws.admin.assets_save_as(
        &save_params(
            &timed_id,
            Some(&timed_version),
            Some(SaveAsSelection {
                scope: None,
                sequence: None,
                frame_keys: None,
                timing: None,
                timed: Some(spec.clone()),
            }),
            "/err-required-with-timed",
        ),
        None,
    ));
    assert_eq!(required_with_timed.code, ErrorCode::InvalidRequest);
    assert_eq!(
        required_with_timed.details["field"],
        json!("selection.scope")
    );
    assert_eq!(
        required_with_timed.details["reason"],
        json!("timed_selection_required")
    );

    let bad_track_spec = TimedSamplingSpec {
        track_id: Some("missing".to_string()),
        ..spec.clone()
    };
    let bad_track = expect_api_error(ws.admin.assets_save_as(
        &save_params(
            &timed_id,
            Some(&timed_version),
            Some(SaveAsSelection {
                scope: Some(SelectionScope::Timed),
                sequence: None,
                frame_keys: None,
                timing: None,
                timed: Some(bad_track_spec),
            }),
            "/err-bad-track",
        ),
        None,
    ));
    assert_eq!(bad_track.code, ErrorCode::InvalidRequest);
    assert_eq!(
        bad_track.details["field"],
        json!("selection.timed.track_id")
    );
    assert_eq!(bad_track.details["reason"], json!("track_not_found"));

    let timed_field_on_sequence = expect_api_error(ws.admin.assets_save_as(
        &save_params(
            &timed_id,
            Some(&timed_version),
            Some(SaveAsSelection {
                scope: Some(SelectionScope::Sequence),
                sequence: None,
                frame_keys: None,
                timing: None,
                timed: Some(spec.clone()),
            }),
            "/err-field-not-allowed",
        ),
        None,
    ));
    assert_eq!(timed_field_on_sequence.code, ErrorCode::InvalidRequest);
    assert_eq!(
        timed_field_on_sequence.details["field"],
        json!("selection.timed")
    );
    assert_eq!(
        timed_field_on_sequence.details["reason"],
        json!("field_not_allowed")
    );

    let timed_not_applicable = expect_api_error(ws.admin.assets_save_as(
        &save_params(
            &text_id,
            None,
            Some(SaveAsSelection {
                scope: Some(SelectionScope::Timed),
                sequence: None,
                frame_keys: None,
                timing: None,
                timed: Some(spec.clone()),
            }),
            "/err-timed-not-applicable",
        ),
        None,
    ));
    assert_eq!(timed_not_applicable.code, ErrorCode::InvalidRequest);
    assert_eq!(
        timed_not_applicable.details["field"],
        json!("selection.scope")
    );
    assert_eq!(
        timed_not_applicable.details["reason"],
        json!("timed_not_applicable")
    );
    let timed_not_applicable_omitted = expect_api_error(ws.admin.assets_save_as(
        &save_params(
            &text_id,
            None,
            Some(SaveAsSelection {
                scope: None,
                sequence: None,
                frame_keys: None,
                timing: None,
                timed: Some(spec),
            }),
            "/err-timed-not-applicable-omitted",
        ),
        None,
    ));
    assert_eq!(timed_not_applicable_omitted.code, ErrorCode::InvalidRequest);
    assert_eq!(
        timed_not_applicable_omitted.details["field"],
        json!("selection.scope")
    );
    assert_eq!(
        timed_not_applicable_omitted.details["reason"],
        json!("timed_not_applicable")
    );

    // Source export manifest records the bound version's actual asset class.
    let target = ws._tmp.path().join("source-doc-export");
    fs::create_dir_all(&target).unwrap();
    let submit = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: target.to_string_lossy().into_owned(),
                relative_dir: Some("out".to_string()),
                spec: Some(ExportSpec {
                    mode: Some(ExportMode::SourceFiles),
                    format: Some(ExportFormat::Png),
                    selection: None,
                    timed: None,
                }),
                items: vec![ExportItemRequest {
                    asset_id: text_id,
                    version_id: None,
                }],
            },
            Some("source-doc-export"),
        )
        .expect("submit document source export");
    let job = ws.wait_job(&submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    let delivery = ws
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: submit.delivery_id,
            include_manifest: Some(true),
        })
        .expect("delivery get");
    let manifest: ExportManifest =
        serde_json::from_str(&delivery.manifest_json.expect("manifest")).unwrap();
    assert_eq!(manifest.items[0].source.asset_class, AssetClass::Document);
    assert_eq!(
        manifest.items[0]
            .source_format
            .as_ref()
            .map(|format| format.format_id.as_str()),
        Some("plain_text")
    );
    ws.stop();
}

#[test]
fn timed_reused_source_frames_produce_stable_outputs() {
    if !require_ffmpeg_or_skip("reused source frame outputs") {
        return;
    }
    let mut ws = Workspace::start();
    fs::create_dir_all(ws.root.join("media")).unwrap();
    generate_clip(&ws.root.join("media/clip.mkv"), CLIP_FRAMES, CLIP_SEED);
    let (asset_id, version_id) = ws.import_one("media/clip.mkv");
    let rate = Rational::new(48, 1);
    let spec = timed_spec(0, 100, rate);
    let (_, targets) = compute_timed_targets(&spec).expect("targets");
    assert_eq!(targets.len(), 5);
    let expected_decode_indices: Vec<u32> = targets
        .iter()
        .map(|target| expected_decode_index(target.target_time_ms, CLIP_FRAMES))
        .collect();
    assert!(
        expected_decode_indices
            .windows(2)
            .any(|pair| pair[0] == pair[1]),
        "test clip should reuse source frames: {expected_decode_indices:?}"
    );
    let unique_count = expected_decode_indices
        .iter()
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    assert!(unique_count < expected_decode_indices.len());

    let preview = ws
        .admin
        .previews_timed(&PreviewsTimedParams {
            asset_id: asset_id.clone(),
            version_id: None,
            track_id: None,
            kind: Some(PreviewKind::Filmstrip),
            start_ms: 0,
            end_ms: 100,
            sample_rate_hz: rate,
            columns: None,
            background: None,
            inline: None,
        })
        .expect("reused frames preview");
    assert_eq!(preview.preview.frames.len(), 5);
    for (index, frame) in preview.preview.frames.iter().enumerate() {
        let decode_index = expected_decode_indices[index];
        assert_eq!(frame.decode_index, Some(decode_index));
        assert_eq!(
            frame.pixel_sha256,
            expected_pixel_sha(CLIP_WIDTH, CLIP_HEIGHT, decode_index, CLIP_SEED)
        );
    }

    let export_target = ws._tmp.path().join("reused-export");
    fs::create_dir_all(&export_target).unwrap();
    let export = ws
        .admin
        .assets_export(
            &ExportParams {
                target_dir: export_target.to_string_lossy().into_owned(),
                relative_dir: Some("out".to_string()),
                spec: Some(ExportSpec {
                    mode: Some(ExportMode::TimedFrames),
                    format: Some(ExportFormat::Png),
                    selection: None,
                    timed: Some(spec.clone()),
                }),
                items: vec![ExportItemRequest {
                    asset_id: asset_id.clone(),
                    version_id: Some(version_id.clone()),
                }],
            },
            Some("reused-export"),
        )
        .expect("submit reused export");
    let export_job = ws.wait_job(&export.job_id);
    assert_eq!(export_job.status, JobStatus::Succeeded, "{export_job:?}");
    let delivery = ws
        .admin
        .deliveries_get(&DeliveriesGetParams {
            delivery_id: export.delivery_id,
            include_manifest: Some(true),
        })
        .expect("reused delivery");
    let manifest: ExportManifest =
        serde_json::from_str(&delivery.manifest_json.expect("manifest")).unwrap();
    let item = &manifest.items[0];
    assert_eq!(item.outputs.len(), 5);
    let timed = item.timed_frames.as_ref().expect("timed frames");
    for index in 0..5 {
        let first = expected_decode_indices
            .iter()
            .position(|decode| *decode == expected_decode_indices[index])
            .unwrap();
        assert_eq!(
            timed.frames[index].pixel_sha256,
            timed.frames[first].pixel_sha256
        );
        assert_eq!(item.outputs[index].sha256, item.outputs[first].sha256);
    }

    let save = ws
        .admin
        .assets_save_as(
            &SaveAsParams {
                asset_id,
                version_id: None,
                selection: Some(SaveAsSelection {
                    scope: Some(SelectionScope::Timed),
                    sequence: None,
                    frame_keys: None,
                    timing: None,
                    timed: Some(spec),
                }),
                placement: Some(Placement {
                    path: "/reused-frames".to_string(),
                }),
                metadata: None,
                delivery_id: None,
                delivery_item_index: None,
            },
            Some("reused-save"),
        )
        .expect("submit reused save-as");
    let save_job = ws.wait_job(&save.job_id);
    assert_eq!(save_job.status, JobStatus::Succeeded, "{save_job:?}");
    let JobResult::SaveAs(result) = save_job.result.expect("result") else {
        panic!("expected save-as result");
    };
    assert_eq!(result.frame_count, 5);
    assert_eq!(result.file_count, 5);
    assert_eq!(result.created_blob_count as usize, unique_count);
    ws.stop();
}
