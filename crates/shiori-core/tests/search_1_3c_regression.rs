use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shiori_api::{
    AddImportRootParams, AnalysisBatchParams, AnalysisPolicy, AnalysisProviderDeployment,
    AnalysisProviderKind, AnalysisTrigger, ApiClient, FrameOrder, FrameSpec, FrameStructureMode,
    FrameStructureSpec, GetJobParams, GridSpec, ImportCommitParams, ImportManifest,
    ImportManifestItem, ImportPlanParams, JobResult, JobStatus, MetadataFields, Rect,
    SearchFilters, SearchParams, SearchResult, SearchResultLevel, SequenceSpec,
    SetAnalysisProviderParams, SetAnalysisSettingsParams, Size, TaskKind,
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

struct Workspace {
    _tmp: TempDir,
    library: PathBuf,
    runtime: PathBuf,
    log: PathBuf,
    root: PathBuf,
}

fn make_workspace() -> Workspace {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let root = tmp.path().join("sources");
    fs::create_dir_all(&root).expect("sources root");
    Workspace {
        _tmp: tmp,
        library,
        runtime,
        log,
        root,
    }
}

fn wait_until<T>(label: &str, mut predicate: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(value) = predicate() {
            return value;
        }
        assert!(Instant::now() < deadline, "timeout waiting for {label}");
        std::thread::sleep(Duration::from_millis(25));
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

#[derive(Clone, Debug)]
struct Imported {
    asset_id: String,
}

fn import_items(
    admin: &mut ApiClient,
    root: &Path,
    items: Vec<ImportManifestItem>,
) -> Vec<Imported> {
    let root_id = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: root.to_string_lossy().into_owned(),
                label: Some("regression".to_string()),
            },
            None,
        )
        .expect("add import root")
        .root
        .root_id;
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest: ImportManifest { items },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("plan import");
    assert_eq!(plan.failure_count, 0, "plan failed: {:?}", plan.items);
    let job_id = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id.trim().to_string(),
            },
            None,
        )
        .expect("commit import")
        .job_id;
    let job = wait_job(admin, &job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "job failed: {job:?}");
    let JobResult::ImportCommit(result) = job.result.expect("import job result") else {
        panic!("expected import_commit job result");
    };
    result
        .items
        .into_iter()
        .map(|item| Imported {
            asset_id: item.asset_id.expect("asset id"),
        })
        .collect()
}

fn search(
    client: &mut ApiClient,
    query: Option<&str>,
    filters: SearchFilters,
    result_level: Option<SearchResultLevel>,
) -> SearchResult {
    client
        .assets_search(&SearchParams {
            query: query.map(str::to_string),
            filters,
            limit: Some(50),
            cursor: None,
            preview: None,
            result_level,
        })
        .expect("assets.search")
}

fn wait_index_coverage(admin: &mut ApiClient, expected_active: u64) {
    wait_until("lexical coverage", || {
        let result = admin.assets_search(&SearchParams::default()).ok()?;
        (result.retrieval.coverage.total_active == expected_active
            && result.retrieval.coverage.lexical_indexed == expected_active)
            .then_some(())
    });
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

fn write_solid_png(root: &Path, relative: &str, width: u32, height: u32, rgba: [u8; 4]) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for _ in 0..(width * height) {
        pixels.extend_from_slice(&rgba);
    }
    fs::write(&path, encode_png(width, height, &pixels)).expect("write png");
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

fn metadata(
    title: Option<&str>,
    summary: Option<&str>,
    description: Option<&str>,
    tags: &[&str],
) -> MetadataFields {
    MetadataFields {
        title: title.map(str::to_string),
        summary: summary.map(str::to_string),
        description: description.map(str::to_string),
        tags: tags.iter().map(|tag| (*tag).to_string()).collect(),
        ..MetadataFields::default()
    }
}

#[test]
fn tag_syntax_is_masked_before_constraint_parsing() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);

    let transparent = search(&mut admin, Some("tag:透明"), SearchFilters::default(), None);
    assert_eq!(
        transparent.interpretation.effective_filters.tags,
        Some(vec!["透明".to_string()])
    );
    assert_eq!(
        transparent.interpretation.effective_filters.transparent,
        None
    );
    assert!(transparent.interpretation.terms.is_empty());
    assert!(transparent.interpretation.soft_intents.is_empty());

    let once = search(
        &mut admin,
        Some("标签:单次"),
        SearchFilters::default(),
        None,
    );
    assert_eq!(
        once.interpretation.effective_filters.tags,
        Some(vec!["单次".to_string()])
    );
    assert_eq!(once.interpretation.effective_filters.loop_play, None);
    assert!(once.interpretation.terms.is_empty());
    assert!(once.interpretation.soft_intents.is_empty());

    let files = search(
        &mut admin,
        Some("tag:files"),
        SearchFilters::default(),
        None,
    );
    assert_eq!(
        files.interpretation.effective_filters.tags,
        Some(vec!["files".to_string()])
    );
    assert_eq!(
        files.interpretation.effective_filters.frame_structure_mode,
        None
    );
    assert!(files.interpretation.terms.is_empty());

    let frames = search(&mut admin, Some("tag:7帧"), SearchFilters::default(), None);
    assert_eq!(
        frames.interpretation.effective_filters.tags,
        Some(vec!["7帧".to_string()])
    );
    assert_eq!(
        frames.interpretation.effective_filters.playback_frame_count,
        None
    );
    assert!(frames.interpretation.terms.is_empty());

    let equals = search(&mut admin, Some("tag=透明"), SearchFilters::default(), None);
    assert_eq!(
        equals.interpretation.effective_filters.tags,
        Some(vec!["透明".to_string()])
    );
    assert_eq!(equals.interpretation.effective_filters.transparent, None);

    let mixed = search(
        &mut admin,
        Some("7帧 tag:透明 12fps"),
        SearchFilters::default(),
        None,
    );
    assert_eq!(
        mixed.interpretation.effective_filters.tags,
        Some(vec!["透明".to_string()])
    );
    assert_eq!(
        mixed.interpretation.effective_filters.playback_frame_count,
        Some(7)
    );
    assert_eq!(mixed.interpretation.effective_filters.fps, Some(12.0));
    assert_eq!(mixed.interpretation.effective_filters.transparent, None);
    assert!(mixed.interpretation.terms.is_empty());
    assert!(mixed.interpretation.soft_intents.is_empty());

    proc.stop();
}

#[test]
fn dimension_phrases_use_longest_char_masked_keywords() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);

    let cell = search(
        &mut admin,
        Some("单帧尺寸 64x64"),
        SearchFilters::default(),
        None,
    );
    assert_eq!(
        cell.interpretation.parsed_constraints.cell_size,
        Some(Size {
            width: 64,
            height: 64
        })
    );
    assert_eq!(cell.interpretation.parsed_constraints.width, None);
    assert_eq!(cell.interpretation.parsed_constraints.height, None);
    assert!(cell.interpretation.terms.is_empty());
    assert!(cell.interpretation.soft_intents.is_empty());
    assert!(cell.retrieval.modes_used.is_empty());

    let cell_with_terms = search(
        &mut admin,
        Some("灰白能量 单帧尺寸 64x64"),
        SearchFilters::default(),
        None,
    );
    assert_eq!(
        cell_with_terms.interpretation.parsed_constraints.cell_size,
        Some(Size {
            width: 64,
            height: 64
        })
    );
    assert_eq!(cell_with_terms.interpretation.terms, vec!["灰白", "能量"]);
    assert!(
        cell_with_terms
            .interpretation
            .terms
            .iter()
            .all(|term| !term.contains("尺寸"))
    );

    let source = search(
        &mut admin,
        Some("source size 128x128"),
        SearchFilters::default(),
        None,
    );
    assert_eq!(source.interpretation.parsed_constraints.width, Some(128));
    assert_eq!(source.interpretation.parsed_constraints.height, Some(128));
    assert_eq!(source.interpretation.parsed_constraints.cell_size, None);
    assert!(source.interpretation.terms.is_empty());
    assert!(source.interpretation.soft_intents.is_empty());
    assert!(source.retrieval.modes_used.is_empty());

    let source_with_terms = search(
        &mut admin,
        Some("灰白能量 source size 128x128"),
        SearchFilters::default(),
        None,
    );
    assert_eq!(
        source_with_terms.interpretation.parsed_constraints.width,
        Some(128)
    );
    assert_eq!(
        source_with_terms.interpretation.parsed_constraints.height,
        Some(128)
    );
    assert_eq!(source_with_terms.interpretation.terms, vec!["灰白", "能量"]);
    assert!(
        source_with_terms
            .interpretation
            .terms
            .iter()
            .all(|term| !term.contains("source") && !term.contains("size"))
    );

    let frame_size = search(
        &mut admin,
        Some("帧尺寸 64x64"),
        SearchFilters::default(),
        None,
    );
    assert_eq!(
        frame_size.interpretation.parsed_constraints.cell_size,
        Some(Size {
            width: 64,
            height: 64
        })
    );
    assert!(frame_size.interpretation.terms.is_empty());

    let original_size = search(
        &mut admin,
        Some("原图尺寸 256x128"),
        SearchFilters::default(),
        None,
    );
    assert_eq!(
        original_size.interpretation.parsed_constraints.width,
        Some(256)
    );
    assert_eq!(
        original_size.interpretation.parsed_constraints.height,
        Some(128)
    );
    assert!(original_size.interpretation.terms.is_empty());

    proc.stop();
}

fn grid_structure(columns: u32, rows: u32, cell: [u32; 2]) -> FrameStructureSpec {
    let frames = (0..columns * rows)
        .map(|index| format!("f{index:02}"))
        .collect();
    FrameStructureSpec {
        mode: FrameStructureMode::Grid,
        grid: Some(GridSpec {
            columns,
            rows,
            origin: [0, 0],
            cell,
            gap: [0, 0],
            order: FrameOrder::RowMajor,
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
    }
}

#[test]
fn combined_source_and_cell_dimensions_parse_in_any_order() {
    let workspace = make_workspace();
    write_solid_png(
        &workspace.root,
        "dims/match.png",
        128,
        128,
        [200, 200, 200, 255],
    );
    write_solid_png(
        &workspace.root,
        "dims/source_mismatch.png",
        256,
        128,
        [200, 200, 200, 255],
    );
    write_solid_png(
        &workspace.root,
        "dims/cell_mismatch.png",
        128,
        128,
        [200, 200, 200, 255],
    );
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);

    let cases = [
        ("原图尺寸 128x128 单帧尺寸 64x64", 128, 128, 64, 64),
        ("原图 128x128 单帧 64x64", 128, 128, 64, 64),
        ("64x64 单帧尺寸 128x128", 64, 64, 128, 128),
        ("单帧尺寸 64x64 原图尺寸 128x128", 128, 128, 64, 64),
        ("source size 128x128 cell size 64x64", 128, 128, 64, 64),
        ("cell size 64x64 source size 128x128", 128, 128, 64, 64),
        ("source size 128x128 frame size 64x64", 128, 128, 64, 64),
        ("128x128 原图尺寸 64x64 单帧尺寸", 128, 128, 64, 64),
        ("128x128 原图 64x64 单帧", 128, 128, 64, 64),
        ("128x128 原图，64x64 单帧", 128, 128, 64, 64),
        ("128x128 原图尺寸，64x64 单帧尺寸", 128, 128, 64, 64),
        ("128x128 source 64x64 cell", 128, 128, 64, 64),
        ("64x64 cell 128x128 source", 128, 128, 64, 64),
        ("128x128原图64x64单帧", 128, 128, 64, 64),
        ("128x128原图尺寸64x64单帧尺寸", 128, 128, 64, 64),
        ("128x128 source dimensions 64x64 cell", 128, 128, 64, 64),
        ("128x128 cell 64x64 source 256x256", 256, 256, 64, 64),
        ("cell 64x64 source 256x256", 256, 256, 64, 64),
        ("cell 64x64 source 256x256 128x128", 256, 256, 64, 64),
        ("cell 64x64 128x128 source 256x256", 256, 256, 64, 64),
        ("原图尺寸 256x256 128x128 单帧尺寸 64x64", 256, 256, 64, 64),
    ];
    for (query, width, height, cell_width, cell_height) in cases {
        let result = search(&mut admin, Some(query), SearchFilters::default(), None);
        let parsed = &result.interpretation.parsed_constraints;
        let effective = &result.interpretation.effective_filters;
        assert_eq!(parsed.width, Some(width), "{query}: parsed {parsed:?}");
        assert_eq!(parsed.height, Some(height), "{query}: parsed {parsed:?}");
        assert_eq!(
            parsed.cell_size,
            Some(Size {
                width: cell_width,
                height: cell_height,
            }),
            "{query}: parsed {parsed:?}"
        );
        assert_eq!(
            effective.width,
            Some(width),
            "{query}: effective {effective:?}"
        );
        assert_eq!(
            effective.height,
            Some(height),
            "{query}: effective {effective:?}"
        );
        assert_eq!(
            effective.cell_size,
            Some(Size {
                width: cell_width,
                height: cell_height,
            }),
            "{query}: effective {effective:?}"
        );
        assert!(
            result.interpretation.terms.is_empty(),
            "{query}: terms {:?}",
            result.interpretation.terms
        );
        assert!(
            result.interpretation.soft_intents.is_empty(),
            "{query}: soft intents {:?}",
            result.interpretation.soft_intents
        );
    }

    for query in [
        "128x128 source dimensions",
        "128x128 source resolution",
        "128x128 image dimensions",
    ] {
        let result = search(&mut admin, Some(query), SearchFilters::default(), None);
        let parsed = &result.interpretation.parsed_constraints;
        let effective = &result.interpretation.effective_filters;
        assert_eq!(parsed.width, Some(128), "{query}: parsed {parsed:?}");
        assert_eq!(parsed.height, Some(128), "{query}: parsed {parsed:?}");
        assert_eq!(parsed.cell_size, None, "{query}: parsed {parsed:?}");
        assert_eq!(
            effective.width,
            Some(128),
            "{query}: effective {effective:?}"
        );
        assert_eq!(
            effective.height,
            Some(128),
            "{query}: effective {effective:?}"
        );
        assert_eq!(
            effective.cell_size, None,
            "{query}: effective {effective:?}"
        );
        assert!(
            result.interpretation.terms.is_empty(),
            "{query}: terms {:?}",
            result.interpretation.terms
        );
        assert!(
            result.interpretation.soft_intents.is_empty(),
            "{query}: soft intents {:?}",
            result.interpretation.soft_intents
        );
    }

    let assert_shape = |admin: &mut ApiClient,
                        query: &str,
                        width: Option<(u32, u32)>,
                        cell: Option<(u32, u32)>,
                        terms: &[&str]| {
        let result = search(admin, Some(query), SearchFilters::default(), None);
        let parsed = &result.interpretation.parsed_constraints;
        let effective = &result.interpretation.effective_filters;
        let expected_width = width.map(|(value, _)| value);
        let expected_height = width.map(|(_, value)| value);
        assert_eq!(parsed.width, expected_width, "{query}: parsed {parsed:?}");
        assert_eq!(parsed.height, expected_height, "{query}: parsed {parsed:?}");
        let expected_cell = cell.map(|(value, height)| Size {
            width: value,
            height,
        });
        assert_eq!(
            parsed.cell_size, expected_cell,
            "{query}: parsed {parsed:?}"
        );
        assert_eq!(
            effective.width, expected_width,
            "{query}: effective {effective:?}"
        );
        assert_eq!(
            effective.height, expected_height,
            "{query}: effective {effective:?}"
        );
        assert_eq!(
            effective.cell_size, expected_cell,
            "{query}: effective {effective:?}"
        );
        let expected_terms: Vec<String> = terms.iter().map(|term| (*term).to_string()).collect();
        assert_eq!(
            result.interpretation.terms, expected_terms,
            "{query}: terms"
        );
        assert!(
            result.interpretation.soft_intents.is_empty(),
            "{query}: soft intents {:?}",
            result.interpretation.soft_intents
        );
    };

    assert_shape(
        &mut admin,
        "64x64 原图尺寸 128x128",
        Some((128, 128)),
        None,
        &[],
    );
    assert_shape(
        &mut admin,
        "128x128 64x64 source",
        Some((64, 64)),
        None,
        &[],
    );
    assert_shape(&mut admin, "128x128 原图 64x64", Some((64, 64)), None, &[]);
    assert_shape(&mut admin, "128x128", Some((128, 128)), None, &[]);
    assert_shape(&mut admin, "cell 64x64", None, Some((64, 64)), &[]);
    assert_shape(
        &mut admin,
        "profiles 128x128",
        Some((128, 128)),
        None,
        &["profiles"],
    );
    assert_shape(
        &mut admin,
        "resources 128x128",
        Some((128, 128)),
        None,
        &["resources"],
    );
    assert_shape(&mut admin, "tag:128x128", None, None, &[]);
    assert_shape(&mut admin, "tag:单帧尺寸 128x128", None, None, &[]);
    assert_shape(&mut admin, "tag:原图尺寸 128x128", None, None, &[]);
    // Zero dimensions are rejected and remain a term; malformed `1x1x1`
    // parses its leading pair and leaves `x1`; duplicate pairs deterministically
    // keep the first pair as the default source.
    assert_shape(&mut admin, "0x0", None, None, &["0x0"]);
    assert_shape(&mut admin, "1x1x1", Some((1, 1)), None, &["x1"]);
    assert_shape(&mut admin, "128x128 128x128", Some((128, 128)), None, &[]);

    let assets = import_items(
        &mut admin,
        &workspace.root,
        vec![
            ImportManifestItem {
                source: "dims/match.png".to_string(),
                files: None,
                metadata: Some(metadata(Some("spriteitem match"), None, None, &[])),
                frame_structure: Some(grid_structure(2, 2, [64, 64])),
                placement: None,
            },
            ImportManifestItem {
                source: "dims/source_mismatch.png".to_string(),
                files: None,
                metadata: Some(metadata(
                    Some("spriteitem source mismatch"),
                    None,
                    None,
                    &[],
                )),
                frame_structure: Some(grid_structure(4, 2, [64, 64])),
                placement: None,
            },
            ImportManifestItem {
                source: "dims/cell_mismatch.png".to_string(),
                files: None,
                metadata: Some(metadata(Some("spriteitem cell mismatch"), None, None, &[])),
                frame_structure: Some(grid_structure(4, 4, [32, 32])),
                placement: None,
            },
        ],
    );
    wait_index_coverage(&mut admin, 3);

    for query in [
        "spriteitem 原图尺寸 128x128 单帧尺寸 64x64",
        "spriteitem 单帧尺寸 64x64 原图尺寸 128x128",
        "spriteitem source size 128x128 cell size 64x64",
        "spriteitem cell size 64x64 source size 128x128",
    ] {
        let result = search(&mut admin, Some(query), SearchFilters::default(), None);
        assert_eq!(result.interpretation.terms, vec!["spriteitem"], "{query}");
        assert_eq!(result.items.len(), 1, "{query}: {result:?}");
        assert_eq!(result.items[0].asset_id, assets[0].asset_id, "{query}");
    }

    proc.stop();
}

#[test]
fn ascii_constraint_keywords_require_word_boundaries_and_longest_match() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);

    for (query, expected_term) in [
        ("profiles", "profiles"),
        ("framework", "framework"),
        ("grids", "grids"),
        ("explicitly", "explicitly"),
    ] {
        let result = search(&mut admin, Some(query), SearchFilters::default(), None);
        let parsed = &result.interpretation.parsed_constraints;
        assert_eq!(
            parsed.frame_structure_mode, None,
            "{query} must not parse a mode: {:?}",
            parsed
        );
        assert_eq!(
            parsed.asset_class, None,
            "{query} must not parse an asset class: {:?}",
            parsed
        );
        assert_eq!(
            parsed.playback_frame_count, None,
            "{query} must not parse a frame count: {:?}",
            parsed
        );
        assert_eq!(parsed.fps, None, "{query} must not parse fps: {:?}", parsed);
        assert_eq!(result.interpretation.terms, vec![expected_term.to_string()]);
    }

    let fps = search(&mut admin, Some("12fps"), SearchFilters::default(), None);
    assert_eq!(fps.interpretation.parsed_constraints.fps, Some(12.0));
    assert!(fps.interpretation.terms.is_empty());

    let hyphen = search(&mut admin, Some("7-frame"), SearchFilters::default(), None);
    assert_eq!(
        hyphen
            .interpretation
            .parsed_constraints
            .playback_frame_count,
        Some(7)
    );
    assert!(hyphen.interpretation.terms.is_empty());

    proc.stop();
}

#[test]
fn once_play_phrase_is_masked_with_longest_match() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);

    let result = search(
        &mut admin,
        Some("7帧 12fps 一次播放 透明"),
        SearchFilters::default(),
        None,
    );
    let parsed = &result.interpretation.parsed_constraints;
    assert_eq!(parsed.playback_frame_count, Some(7));
    assert_eq!(parsed.fps, Some(12.0));
    assert_eq!(parsed.loop_play, Some(false));
    assert_eq!(parsed.transparent, Some(true));
    assert!(result.interpretation.terms.is_empty());
    assert!(result.interpretation.soft_intents.is_empty());
    assert!(
        result
            .interpretation
            .terms
            .iter()
            .all(|term| !term.contains("播放"))
    );

    proc.stop();
}

#[test]
fn low_confidence_suggestions_are_evidence_based_and_keep_hard_constraints() {
    let workspace = make_workspace();
    write_solid_png(
        &workspace.root,
        "low/item.png",
        64,
        64,
        [200, 200, 200, 255],
    );
    write_solid_png(
        &workspace.root,
        "high/item.png",
        64,
        64,
        [200, 200, 200, 255],
    );
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_items(
        &mut admin,
        &workspace.root,
        vec![
            ImportManifestItem {
                source: "low/item.png".to_string(),
                files: None,
                metadata: Some(metadata(
                    Some("low sprite"),
                    Some("plain"),
                    Some("red"),
                    &["low"],
                )),
                frame_structure: Some(single_structure()),
                placement: None,
            },
            ImportManifestItem {
                source: "high/item.png".to_string(),
                files: None,
                metadata: Some(metadata(
                    Some("red"),
                    Some("plain"),
                    Some("plain"),
                    &["high"],
                )),
                frame_structure: Some(single_structure()),
                placement: None,
            },
        ],
    );
    wait_index_coverage(&mut admin, 2);

    let low = search(
        &mut admin,
        Some("red"),
        SearchFilters {
            tags: Some(vec!["low".to_string()]),
            ..SearchFilters::default()
        },
        None,
    );
    assert_eq!(low.items.len(), 1);
    assert_eq!(low.items[0].asset_id, assets[0].asset_id);
    assert!(
        low.interpretation
            .soft_intents
            .iter()
            .any(|intent| intent.kind == "color" && intent.value == "red"),
        "soft intents: {:?}",
        low.interpretation.soft_intents
    );
    assert!(
        low.suggestions
            .iter()
            .any(|suggestion| suggestion.contains("Add terms from an asset title or tags")),
        "suggestions: {:?}",
        low.suggestions
    );
    let soft_suggestion = low
        .suggestions
        .iter()
        .find(|suggestion| suggestion.contains("soft intents"))
        .unwrap_or_else(|| panic!("missing soft intent suggestion: {:?}", low.suggestions));
    assert!(soft_suggestion.contains("color=red"), "{soft_suggestion}");
    assert!(
        soft_suggestion.contains("remain unchanged"),
        "{soft_suggestion}"
    );
    assert!(soft_suggestion.contains("constraints"));
    assert!(soft_suggestion.contains("filters"));
    assert!(soft_suggestion.contains("scope"));
    for suggestion in &low.suggestions {
        let lower = suggestion.to_lowercase();
        assert!(!lower.contains("trash"));
        assert!(!lower.contains("deleted"));
        assert!(!lower.contains("bypass"));
    }

    let high = search(
        &mut admin,
        Some("red"),
        SearchFilters {
            tags: Some(vec!["high".to_string()]),
            ..SearchFilters::default()
        },
        None,
    );
    assert_eq!(high.items.len(), 1);
    assert!(
        high.interpretation
            .soft_intents
            .iter()
            .any(|intent| intent.kind == "color" && intent.value == "red")
    );
    assert!(
        high.suggestions.is_empty(),
        "high confidence result should not suggest: {:?}",
        high.suggestions
    );

    proc.stop();
}

type StubCalls = Arc<Mutex<Vec<(String, Option<String>)>>>;

struct StubServer {
    endpoint: String,
    calls: StubCalls,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl StubServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub");
        let addr = listener.local_addr().expect("stub addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let calls = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let server_calls = Arc::clone(&calls);
        let server_stop = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !server_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let calls = Arc::clone(&server_calls);
                        std::thread::spawn(move || handle_stub_connection(stream, &calls));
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
            calls,
            stop,
            handle: Some(handle),
        }
    }

    fn query_calls(&self) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(task, _)| task == "query_embedding")
            .count()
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

fn handle_stub_connection(mut stream: TcpStream, calls: &StubCalls) {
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
                    && let Some(pos) = raw.windows(4).position(|window| window == b"\r\n\r\n")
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
    let body = &raw[end..(end + content_length).min(raw.len())];
    let Ok(request) = serde_json::from_slice::<Value>(body) else {
        return;
    };
    let task_kind = request
        .get("task_kind")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let frame_key = request
        .pointer("/unit/frame_key")
        .and_then(Value::as_str)
        .map(str::to_string);
    calls
        .lock()
        .unwrap()
        .push((task_kind.clone(), frame_key.clone()));
    let embedding: Vec<f32> = match task_kind.as_str() {
        "query_embedding" => vec![1.0, 0.0],
        "visual_embedding" => match frame_key.as_deref() {
            Some(key) if key.starts_with('m') => vec![0.8, 0.2],
            Some(key) if key.starts_with('e') || key.starts_with('y') => vec![1.0, 0.0],
            _ => vec![0.0, 1.0],
        },
        _ => vec![0.0, 1.0],
    };
    let response = json!({ "embedding": embedding });
    let body_bytes = serde_json::to_vec(&response).unwrap_or_default();
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body_bytes.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body_bytes);
    let _ = stream.flush();
}

fn configure_analysis(admin: &mut ApiClient, server: &StubServer) {
    admin
        .analysis_settings_set(
            &SetAnalysisSettingsParams {
                timezone: Some("UTC".to_string()),
                daily_budget_cents: Some(100_000),
                max_concurrency: Some(4),
            },
            None,
        )
        .expect("analysis settings");
    admin
        .analysis_provider_set(
            &SetAnalysisProviderParams {
                provider_id: "stub".to_string(),
                kind: AnalysisProviderKind::HttpJson,
                endpoint: server.endpoint.clone(),
                model: "stub-model".to_string(),
                version: "1".to_string(),
                capabilities: vec![TaskKind::VisualEmbedding],
                cost_cents_per_call: 1,
                api_key_env: None,
                enabled: Some(true),

                deployment: AnalysisProviderDeployment::External,
                local_capabilities: Vec::new(),
                shared_image_text_space: false,
            },
            None,
        )
        .expect("provider set");
    admin
        .analysis_policy_set(
            &AnalysisPolicy {
                task_kind: TaskKind::VisualEmbedding,
                enabled: true,
                trigger: AnalysisTrigger::Manual,
                windows: None,
                provider_id: Some("stub".to_string()),
                outbound_authorized: true,
            },
            None,
        )
        .expect("policy set");
}

fn multi_sequence_structure(
    main_frames: &[(&str, bool)],
    alt_frames: &[(&str, bool)],
    rects: &[(&str, u32, u32)],
) -> FrameStructureSpec {
    let frames = rects
        .iter()
        .map(|(key, x, y)| FrameSpec {
            key: (*key).to_string(),
            source_file: None,
            source_file_ordinal: None,
            rect: Some(Rect {
                x: *x,
                y: *y,
                width: 64,
                height: 64,
            }),
            rotated: None,
            trim: None,
            source_size: None,
            pivot: None,
            empty: Some(
                main_frames
                    .iter()
                    .chain(alt_frames.iter())
                    .find(|(name, _)| *name == *key)
                    .map(|(_, empty)| *empty)
                    .unwrap_or(false),
            ),
        })
        .collect();
    FrameStructureSpec {
        mode: FrameStructureMode::Explicit,
        grid: None,
        empty_keys: None,
        frames: Some(frames),
        sequences: Some(vec![
            SequenceSpec {
                name: "main".to_string(),
                frames: main_frames
                    .iter()
                    .map(|(key, _)| (*key).to_string())
                    .collect(),
                fps: Some(12.0),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            },
            SequenceSpec {
                name: "alt".to_string(),
                frames: alt_frames
                    .iter()
                    .map(|(key, _)| (*key).to_string())
                    .collect(),
                fps: Some(24.0),
                frame_durations_ms: None,
                loop_play: true,
                pivot: None,
            },
        ]),
    }
}

#[test]
fn visual_route_is_restricted_to_matched_sequence_frames() {
    let workspace = make_workspace();
    let server = StubServer::start();
    write_solid_png(
        &workspace.root,
        "multi/one.png",
        320,
        64,
        [200, 200, 200, 255],
    );
    write_solid_png(
        &workspace.root,
        "multi/two.png",
        320,
        64,
        [200, 200, 200, 255],
    );
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_items(
        &mut admin,
        &workspace.root,
        vec![
            ImportManifestItem {
                source: "multi/one.png".to_string(),
                files: None,
                metadata: Some(metadata(
                    Some("neutral sprite"),
                    Some("plain"),
                    Some("plain"),
                    &["first"],
                )),
                frame_structure: Some(multi_sequence_structure(
                    &[("m0", false), ("m1", false), ("m2", false)],
                    &[("e0", false), ("e1", false)],
                    &[
                        ("m0", 0, 0),
                        ("m1", 64, 0),
                        ("m2", 128, 0),
                        ("e0", 192, 0),
                        ("e1", 256, 0),
                    ],
                )),
                placement: None,
            },
            ImportManifestItem {
                source: "multi/two.png".to_string(),
                files: None,
                metadata: Some(metadata(
                    Some("neutral sprite"),
                    Some("plain"),
                    Some("plain"),
                    &["second"],
                )),
                frame_structure: Some(multi_sequence_structure(
                    &[("x0", true), ("x1", true), ("x2", true)],
                    &[("y0", false), ("y1", false)],
                    &[
                        ("x0", 0, 0),
                        ("x1", 64, 0),
                        ("x2", 128, 0),
                        ("y0", 192, 0),
                        ("y1", 256, 0),
                    ],
                )),
                placement: None,
            },
        ],
    );
    configure_analysis(&mut admin, &server);
    let ids: Vec<String> = assets.iter().map(|asset| asset.asset_id.clone()).collect();
    let submit = admin
        .analysis_batch_submit(
            &AnalysisBatchParams {
                task_kind: TaskKind::VisualEmbedding,
                asset_ids: Some(ids),
                retry_failed: Some(false),
                asset_class: None,
                collection_id: None,
            },
            None,
        )
        .expect("submit visual batch");
    let job = wait_job(&mut admin, &submit.job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
    wait_until("visual coverage", || {
        let result = admin.assets_search(&SearchParams::default()).ok()?;
        (result.retrieval.coverage.visual_vector_indexed >= 2).then_some(())
    });

    let queries_before_pure = server.query_calls();
    let pure = search(
        &mut admin,
        Some("单帧尺寸 64x64"),
        SearchFilters::default(),
        None,
    );
    assert_eq!(
        pure.interpretation.parsed_constraints.cell_size,
        Some(Size {
            width: 64,
            height: 64
        })
    );
    assert!(pure.interpretation.terms.is_empty());
    assert_eq!(
        server.query_calls(),
        queries_before_pure,
        "pure constraint query must not invoke query_embedding"
    );

    // Asset one: both sequences have vectors; the alt sequence is closer to
    // the query, but filtering to main must keep the best frame inside main.
    let filters_one = SearchFilters {
        tags: Some(vec!["first".to_string()]),
        playback_frame_count: Some(3),
        ..SearchFilters::default()
    };
    let asset_result = search(&mut admin, Some("红色"), filters_one.clone(), None);
    assert_eq!(asset_result.items.len(), 1, "{asset_result:?}");
    let card = &asset_result.items[0];
    assert_eq!(card.matched_sequence.as_deref(), Some("main"));
    let matched_frame = card
        .matched_frame_key
        .as_deref()
        .expect("matched frame key");
    assert!(
        matched_frame.starts_with('m'),
        "matched_frame_key must stay in matched sequence: {matched_frame}"
    );
    assert!(
        card.reasons.iter().any(|reason| {
            reason.kind == shiori_api::HitReasonKind::VisualVector
                && reason.field.starts_with("frame:m")
        }),
        "visual reason must reference a main frame: {:?}",
        card.reasons
    );

    let frame_result = search(
        &mut admin,
        Some("红色"),
        filters_one,
        Some(SearchResultLevel::Frame),
    );
    assert!(!frame_result.items.is_empty());
    for frame_card in &frame_result.items {
        assert_eq!(frame_card.matched_sequence.as_deref(), Some("main"));
        assert!(
            frame_card
                .frame_key
                .as_deref()
                .is_some_and(|key| key.starts_with('m')),
            "unexpected frame: {frame_card:?}"
        );
    }

    // Asset two: visual vectors exist only for the non-matching alt sequence
    // (main is all confirmed empty). Filtering to main must not call the visual
    // query embedding or return a card with an alt frame key.
    let queries_before_alt_only = server.query_calls();
    let empty = search(
        &mut admin,
        Some("红色"),
        SearchFilters {
            tags: Some(vec!["second".to_string()]),
            playback_frame_count: Some(3),
            ..SearchFilters::default()
        },
        None,
    );
    assert!(
        empty.items.is_empty(),
        "non-matching sequence vectors must not produce results: {:?}",
        empty.items
    );
    assert_eq!(
        server.query_calls(),
        queries_before_alt_only,
        "visual query embedding must be skipped when only non-matching sequence vectors exist"
    );

    let alt_result = search(
        &mut admin,
        Some("红色"),
        SearchFilters {
            tags: Some(vec!["second".to_string()]),
            playback_frame_count: Some(2),
            ..SearchFilters::default()
        },
        None,
    );
    assert_eq!(alt_result.items.len(), 1, "{alt_result:?}");
    assert_eq!(alt_result.items[0].matched_sequence.as_deref(), Some("alt"));
    assert!(
        alt_result.items[0]
            .matched_frame_key
            .as_deref()
            .is_some_and(|key| key.starts_with('y')),
        "matching alt sequence should still return alt frames: {:?}",
        alt_result.items[0]
    );

    proc.stop();
}
