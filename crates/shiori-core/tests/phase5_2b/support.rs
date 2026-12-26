use super::*;

pub(crate) use super::stub::*;
#[allow(unused_imports)]
pub use shiori_testkit::assert::expect_api_error;
pub use shiori_testkit::process::CoreServer;

pub(crate) const TEST_CLOCK: &str = "2026-12-24T12:00:00Z";

pub(crate) const FPS: u32 = 25;

pub(crate) const FRAMES: usize = 100;

pub(crate) const WIDTH: u32 = 16;

pub(crate) const HEIGHT: u32 = 16;

pub(crate) const AUDIO_MS: u64 = 4_000;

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
                    label: Some("phase5_2b".to_string()),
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

    pub(crate) fn import_items(&mut self, items: Vec<ImportManifestItem>) -> Vec<(String, String)> {
        let plan = self.plan(items);
        assert_eq!(plan.failure_count, 0, "plan: {plan:?}");
        let job = self.commit_plan(&plan);
        assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
        let JobResult::ImportCommit(commit) = job.result.expect("commit result") else {
            panic!("expected import commit");
        };
        commit
            .items
            .iter()
            .map(|item| {
                (
                    item.asset_id.clone().expect("asset_id"),
                    item.version_id.clone().expect("version_id"),
                )
            })
            .collect()
    }

    pub(crate) fn wait_job(&mut self, job_id: &str) -> JobView {
        shiori_testkit::wait::wait_job_terminal(&mut self.admin, job_id)
    }

    pub(crate) fn wait_media_index(&mut self, asset_id: &str, version_id: &str) -> JobView {
        let deadline = Instant::now() + Duration::from_secs(40);
        loop {
            let list = self
                .admin
                .jobs_list(&JobsListParams {
                    kind: Some(JobKind::MediaIndex),
                    limit: Some(50),
                    ..Default::default()
                })
                .expect("jobs list");
            for summary in &list.jobs {
                let job = self
                    .admin
                    .jobs_get(&GetJobParams {
                        job_id: summary.job_id.clone(),
                    })
                    .expect("jobs get");
                if let Some(JobResult::MediaIndex(result)) = &job.result
                    && result.asset_id == asset_id
                    && result.version_id == version_id
                    && job.status.is_terminal()
                {
                    return job;
                }
                if !job.status.is_terminal()
                    && let Some(JobResult::MediaIndex(_)) = &job.result
                {
                    continue;
                }
            }
            let inspect = self
                .admin
                .content_inspect(&ContentInspectParams {
                    asset_id: asset_id.to_string(),
                    version_id: Some(version_id.to_string()),
                    include_units: None,
                    units_limit: None,
                    units_cursor: None,
                })
                .expect("inspect for media index wait");
            if let Some(index) = &inspect.timed_index
                && index.version_id == version_id
                && matches!(index.status.as_str(), "done" | "partial" | "failed")
                && let Some(job_id) = &index.job_id
            {
                let job = self
                    .admin
                    .jobs_get(&GetJobParams {
                        job_id: job_id.clone(),
                    })
                    .expect("jobs get by state");
                if job.status.is_terminal() {
                    return job;
                }
            }
            if Instant::now() >= deadline {
                let log = fs::read_to_string(&self.log).unwrap_or_default();
                panic!("media index job for {asset_id} did not finish; log tail: {log}");
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    pub(crate) fn configure_stub_provider(
        &mut self,
        stub: &ProviderStub,
        deployment: AnalysisProviderDeployment,
        local: Vec<TaskKind>,
    ) {
        self.admin
            .analysis_provider_set(
                &SetAnalysisProviderParams {
                    provider_id: "stub".to_string(),
                    kind: AnalysisProviderKind::HttpJson,
                    endpoint: stub.endpoint.clone(),
                    model: "stub-model".to_string(),
                    version: "v1".to_string(),
                    capabilities: vec![
                        TaskKind::Transcription,
                        TaskKind::VisualEmbedding,
                        TaskKind::Ocr,
                    ],
                    cost_cents_per_call: 0,
                    api_key_env: None,
                    enabled: Some(true),
                    deployment,
                    local_capabilities: local,
                    shared_image_text_space: false,
                },
                Some("provider-stub"),
            )
            .expect("set provider");
        for task in [
            TaskKind::Transcription,
            TaskKind::VisualEmbedding,
            TaskKind::Ocr,
        ] {
            self.admin
                .analysis_policy_set(
                    &AnalysisPolicy {
                        task_kind: task,
                        enabled: true,
                        trigger: AnalysisTrigger::Manual,
                        windows: None,
                        provider_id: Some("stub".to_string()),
                        outbound_authorized: true,
                    },
                    Some(&format!("policy-{}-{:?}", task.as_str(), deployment)),
                )
                .expect("set policy");
        }
    }

    pub(crate) fn run_batch(&mut self, task: TaskKind, asset_id: &str) -> JobView {
        let submit = self
            .admin
            .analysis_batch_submit(
                &AnalysisBatchParams {
                    task_kind: task,
                    asset_ids: Some(vec![asset_id.to_string()]),
                    asset_class: None,
                    collection_id: None,
                    retry_failed: None,
                },
                None,
            )
            .expect("submit batch");
        self.wait_job(&submit.job_id)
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

pub(crate) fn write_wav(
    path: &Path,
    sample_rate: u32,
    duration_ms: u64,
    bursts: &[(u64, u64, f64)],
) {
    let total = (u64::from(sample_rate) * duration_ms / 1000) as usize;
    let mut samples = Vec::with_capacity(total);
    for index in 0..total {
        let ms = index as f64 * 1000.0 / f64::from(sample_rate);
        let mut value = 0.0f64;
        for (start_ms, end_ms, freq) in bursts {
            if ms >= *start_ms as f64 && ms < *end_ms as f64 {
                let t = index as f64 / f64::from(sample_rate);
                value = (2.0 * std::f64::consts::PI * freq * t).sin() * 0.38;
            }
        }
        samples.push((value * 32767.0) as i16);
    }
    let data_len = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
}

pub(crate) fn frame_pixels(index: usize) -> Vec<u8> {
    let scene = (20..40).contains(&index) || (60..80).contains(&index);
    let mut pixels = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    if scene {
        for position in 0..(WIDTH * HEIGHT) {
            if position == 0 {
                pixels.extend_from_slice(&[10, 20, 250, 255]);
            } else {
                pixels.extend_from_slice(&[180, 40, 40, 255]);
            }
        }
    } else {
        let color = if index < 20 {
            [10u8, 10, 10, 255]
        } else if (40..60).contains(&index) {
            [10, 180, 10, 255]
        } else if (80..100).contains(&index) {
            [200, 200, 10, 255]
        } else {
            [30, 60, 90, 255]
        };
        for _ in 0..(WIDTH * HEIGHT) {
            pixels.extend_from_slice(&color);
        }
    }
    pixels
}

pub(crate) fn generate_av_clip(video_path: &Path, audio_bursts: &[(u64, u64, f64)]) {
    if let Some(parent) = video_path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let raw_path = video_path.with_extension("raw");
    let wav_path = video_path.with_extension("wav");
    let mut raw = Vec::with_capacity(FRAMES * (WIDTH * HEIGHT * 4) as usize);
    for index in 0..FRAMES {
        raw.extend_from_slice(&frame_pixels(index));
    }
    fs::write(&raw_path, &raw).unwrap();
    write_wav(&wav_path, 16_000, AUDIO_MS, audio_bursts);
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
        ])
        .arg(format!("{WIDTH}x{HEIGHT}"))
        .args(["-r"])
        .arg(FPS.to_string())
        .arg("-i")
        .arg(&raw_path)
        .arg("-i")
        .arg(&wav_path)
        .args([
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-c:v",
            "ffv1",
            "-pix_fmt",
            "rgba",
            "-c:a",
            "pcm_s16le",
            "-t",
        ])
        .arg(format!("{:.3}", AUDIO_MS as f64 / 1000.0))
        .arg(video_path)
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg failed to encode AV clip");
    let _ = fs::remove_file(&raw_path);
    let _ = fs::remove_file(&wav_path);
}

pub(crate) fn sidecar_srt(first: &str, second: &str) -> String {
    format!(
        "1\n00:00:00,500 --> 00:00:01,200\n{first}\n\n2\n00:00:02,500 --> 00:00:03,100\n{second}\n"
    )
}

// ---------------------------------------------------------------------------
// Provider stub
// ---------------------------------------------------------------------------

pub(crate) fn asset_for_version<'a>(
    items: &'a [SearchCard],
    version_id: &str,
) -> Option<&'a SearchCard> {
    items.iter().find(|card| card.version_id == version_id)
}

pub(crate) fn ocr_active_units(inspect: &ContentInspectResult) -> u32 {
    inspect
        .units_summary
        .kinds
        .get("ocr_frame")
        .copied()
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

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

pub(crate) fn timed_export_spec(start_ms: u64, end_ms: u64) -> ExportSpec {
    ExportSpec {
        mode: Some(ExportMode::TimedFrames),
        format: Some(ExportFormat::Png),
        selection: None,
        timed: Some(TimedSamplingSpec {
            track_id: None,
            start_ms,
            end_ms,
            sample_rate_hz: Rational::new(24, 1),
            playback_fps: None,
        }),
    }
}

pub(crate) fn vector_path(base: &Path, suffix: &str) -> PathBuf {
    base.parent().unwrap().join(format!(
        "{}.{suffix}",
        base.file_stem().unwrap().to_string_lossy()
    ))
}

pub(crate) fn collect_files_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files_recursive(&path, out);
        } else if path.is_file() {
            out.push(path);
        }
    }
}

pub(crate) fn subtitle_unit_snapshot(
    ws: &mut Workspace,
    asset_id: &str,
    version_id: &str,
) -> Vec<(String, u32)> {
    ws.admin
        .content_units(&ContentUnitsParams {
            asset_id: asset_id.to_string(),
            version_id: Some(version_id.to_string()),
            kind: Some("subtitle_cue".to_string()),
            limit: Some(200),
            cursor: None,
        })
        .expect("subtitle units")
        .items
        .into_iter()
        .map(|unit| (unit.unit_id, unit.order_index))
        .collect()
}

impl Drop for Workspace {
    fn drop(&mut self) {
        self.stop();
    }
}
