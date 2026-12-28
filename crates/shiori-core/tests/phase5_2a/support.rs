use super::*;

#[allow(unused_imports)]
pub use shiori_testkit::assert::expect_api_error;
pub use shiori_testkit::process::CoreServer;

pub(crate) const TEST_CLOCK: &str = "2026-12-23T12:00:00Z";

pub(crate) const CLIP_SEED: u8 = 0;

pub(crate) const CLIP_FRAMES: usize = 96;

pub(crate) const CLIP_WIDTH: u32 = 8;

pub(crate) const CLIP_HEIGHT: u32 = 8;

pub(crate) const CLIP_FPS: u32 = 24;

pub(crate) struct Workspace {
    pub(crate) _tmp: TempDir,
    pub(crate) library: PathBuf,
    pub(crate) runtime: PathBuf,
    pub(crate) log: PathBuf,
    pub(crate) root: PathBuf,
    pub(crate) envs: Vec<(String, String)>,
    pub(crate) proc: Option<CoreServer>,
    pub(crate) admin: ApiClient,
}

impl Workspace {
    pub(crate) fn start() -> Self {
        Self::start_env(&[])
    }

    pub(crate) fn start_env(extra_envs: &[(&str, &str)]) -> Self {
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
        let (proc, admin) = CoreServer::start(
            &shiori_testkit::shiori_core_bin!(),
            &library,
            &runtime,
            &log,
            &borrowed,
        );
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

    pub(crate) fn stop(&mut self) {
        if let Some(mut proc) = self.proc.take() {
            proc.stop();
        }
    }

    pub(crate) fn restart(&mut self) {
        self.stop();
        let borrowed: Vec<(&str, &str)> = self
            .envs
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let (proc, admin) = CoreServer::start(
            &shiori_testkit::shiori_core_bin!(),
            &self.library,
            &self.runtime,
            &self.log,
            &borrowed,
        );
        self.proc = Some(proc);
        self.admin = admin;
    }

    pub(crate) fn write(&self, relative: &str, bytes: &[u8]) {
        let path = self.root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, bytes).expect("write root file");
    }

    pub(crate) fn add_root(&mut self) -> String {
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

    pub(crate) fn plan(&mut self, items: Vec<ImportManifestItem>) -> ImportPlanResult {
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

    pub(crate) fn wait_job(&mut self, job_id: &str) -> JobView {
        shiori_testkit::wait::wait_job_terminal(&mut self.admin, job_id)
    }

    pub(crate) fn wait_job_status(&mut self, job_id: &str, status: JobStatus) -> JobView {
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

    pub(crate) fn commit_plan(&mut self, plan: &ImportPlanResult) -> JobView {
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

    pub(crate) fn import_one(&mut self, source: &str) -> (String, String) {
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

    pub(crate) fn get_asset(&mut self, asset_id: &str) -> AssetView {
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

pub(crate) fn item(source: &str) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files: None,
        metadata: None,
        placement: None,
        frame_structure: None,
    }
}

pub(crate) fn copy_dir_recursive(src: &Path, dst: &Path) {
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

pub(crate) fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    if a == 0 { 1 } else { a }
}

pub(crate) fn frame_color(index: u32, seed: u8) -> [u8; 4] {
    let seed = u32::from(seed);
    [
        ((index * 2 + seed) % 256) as u8,
        ((index * 3 + seed * 7) % 256) as u8,
        ((index * 5 + seed * 11) % 256) as u8,
        255,
    ]
}

pub(crate) fn solid_rgba(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity((width * height * 4) as usize);
    for _ in 0..(width * height) {
        out.extend_from_slice(&color);
    }
    out
}

pub(crate) fn expected_pixel_sha(width: u32, height: u32, decode_index: u32, seed: u8) -> String {
    let rgba = solid_rgba(width, height, frame_color(decode_index, seed));
    shiori_core::process::auth::sha256_hex(&rgba)
}

pub(crate) fn expected_pts_ms(index: u32, fps: u32) -> i64 {
    ((f64::from(index) * 1000.0) / f64::from(fps)).round() as i64
}

pub(crate) fn expected_decode_index(target_ms: f64, frame_count: usize) -> u32 {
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

pub(crate) fn generate_clip(path: &Path, frames: usize, seed: u8) {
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

pub(crate) fn generate_audio_wav(path: &Path) {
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

pub(crate) fn timed_spec(start_ms: u64, end_ms: u64, rate: Rational) -> TimedSamplingSpec {
    TimedSamplingSpec {
        track_id: None,
        start_ms,
        end_ms,
        sample_rate_hz: rate,
        playback_fps: None,
    }
}

pub(crate) fn expected_target_ms(index: u32, rate: Rational) -> Rational {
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

pub(crate) fn sample_track(
    time_base: Rational,
    start_pts: i64,
    width: u32,
    height: u32,
) -> TimedTrackView {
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

pub(crate) fn sample_frame(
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

pub(crate) fn downgrade_to_v18(library: &Path) {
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

pub(crate) fn tool_executable(name: &str) -> Option<PathBuf> {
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

pub(crate) fn restricted_tool_dir(base: &Path, tools: &[&str]) -> PathBuf {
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
            // Chocolatey shims embed paths relative to their own directory, so a
            // copied shim cannot find its target. Copy the resolved binary instead.
            let source = shimgen_target(&source).unwrap_or(source);
            fs::copy(&source, &destination).unwrap();
        }
    }
    dir
}

#[cfg(not(unix))]
fn shimgen_target(source: &Path) -> Option<PathBuf> {
    let output = Command::new(source).arg("shimgen-help").output().ok()?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    let marker = "Target: '";
    let start = text.find(marker)? + marker.len();
    let rest = &text[start..];
    let end = rest.find('\'')?;
    let target = PathBuf::from(&rest[..end]);
    target.is_file().then_some(target)
}

pub(crate) fn set_workspace_path(ws: &mut Workspace, path: &str) {
    ws.envs.retain(|(key, _)| key != "PATH");
    ws.envs.push(("PATH".to_string(), path.to_string()));
}

pub(crate) fn generate_audio_with_attached_pic(workspace: &Workspace, relative: &str) {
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

impl Drop for Workspace {
    fn drop(&mut self) {
        self.stop();
    }
}
