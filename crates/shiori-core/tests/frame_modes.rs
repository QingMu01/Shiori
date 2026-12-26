use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::json;
use shiori_api::{
    AddImportRootParams, ApiClient, AssetGetRequest, AssetsGetParams, ClientError,
    ContentReadParams, ErrorCode, FileRole, FileSpec, FrameSpec, FrameStructureMode,
    FrameStructureSpec, ImportCommitParams, ImportManifest, ImportManifestItem, ImportPlanParams,
    JobResult, JobStatus, MetadataFields, Point, PreviewBackground, PreviewKind, PreviewReadParams,
    PreviewsGetParams, Rect, ReplaceContentParams, SearchFilters, SearchParams, SequenceSpec, Size,
};
use shiori_core::samples;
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
        let child = Command::new(core_bin())
            .arg("--library")
            .arg(library)
            .arg("--runtime-dir")
            .arg(runtime)
            .stdin(Stdio::null())
            .stdout(Stdio::from(file))
            .stderr(Stdio::from(err_file))
            .spawn()
            .expect("spawn shiori-core");
        let mut proc = Self {
            child,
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

fn expect_api_error<T: std::fmt::Debug>(result: Result<T, ClientError>) -> shiori_api::ApiError {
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
    root: PathBuf,
}

fn make_workspace() -> Workspace {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let root = tmp.path().join("samples");
    fs::create_dir_all(&root).expect("samples root");
    Workspace {
        _tmp: tmp,
        library,
        runtime,
        log,
        root,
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

fn get_asset(admin: &mut ApiClient, asset_id: &str) -> shiori_api::AssetView {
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
        .unwrap()
}

fn wait_job(admin: &mut ApiClient, job_id: &str) -> shiori_api::JobView {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let job = admin
            .jobs_get(&shiori_api::GetJobParams {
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

fn pattern_rgba(width: u32, height: u32, seed: u32) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let r = ((x * 7 + y * 3 + seed * 11) % 241) as u8;
            let g = ((x * 5 + y * 11 + seed * 13) % 241) as u8;
            let b = ((x * 13 + y * 17 + seed * 19) % 241) as u8;
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    rgba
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

fn raw_crop_rgba(rgba: &[u8], width: u32, rect: Rect) -> Vec<u8> {
    let mut out = Vec::with_capacity((rect.width * rect.height * 4) as usize);
    for row in 0..rect.height {
        let start = (((rect.y + row) as usize) * (width as usize) + rect.x as usize) * 4;
        out.extend_from_slice(&rgba[start..start + rect.width as usize * 4]);
    }
    out
}

fn raw_crop_sha256(rgba: &[u8], width: u32, rect: Rect) -> String {
    shiori_core::process::auth::sha256_hex(raw_crop_rgba(rgba, width, rect))
}

fn compose_expected_canvas(
    rgba: &[u8],
    width: u32,
    rect: Rect,
    rotated: bool,
    trim: Option<Rect>,
    display_width: u32,
    display_height: u32,
) -> Vec<u8> {
    let mut canvas = vec![0u8; (display_width * display_height * 4) as usize];
    let offset_x = trim.map(|t| t.x).unwrap_or(0);
    let offset_y = trim.map(|t| t.y).unwrap_or(0);
    for y in 0..rect.height {
        for x in 0..rect.width {
            let src = pixel_at(rgba, width, rect.x + x, rect.y + y);
            let (dx, dy) = if rotated {
                (rect.height - 1 - y, x)
            } else {
                (x, y)
            };
            let index = (((offset_y + dy) as usize) * (display_width as usize)
                + (offset_x + dx) as usize)
                * 4;
            canvas[index..index + 4].copy_from_slice(&src);
        }
    }
    canvas
}

fn frame_spec(key: &str, rect: Option<Rect>) -> FrameSpec {
    FrameSpec {
        key: key.to_string(),
        source_file: None,
        source_file_ordinal: None,
        rect,
        rotated: None,
        trim: None,
        source_size: None,
        pivot: None,
        empty: None,
    }
}

fn sequence_spec(
    name: &str,
    frames: &[&str],
    fps: Option<f64>,
    durations: Option<Vec<u32>>,
    loop_play: bool,
) -> SequenceSpec {
    SequenceSpec {
        name: name.to_string(),
        frames: frames.iter().map(|key| key.to_string()).collect(),
        fps,
        frame_durations_ms: durations,
        loop_play,
        pivot: None,
    }
}

fn frame_structure(
    mode: FrameStructureMode,
    frames: Option<Vec<FrameSpec>>,
    sequences: Option<Vec<SequenceSpec>>,
) -> FrameStructureSpec {
    FrameStructureSpec {
        mode,
        grid: None,
        empty_keys: None,
        frames,
        sequences,
    }
}

fn manifest_item(
    source: &str,
    files: Option<Vec<FileSpec>>,
    frame_structure: FrameStructureSpec,
) -> ImportManifestItem {
    ImportManifestItem {
        source: source.to_string(),
        files,
        metadata: Some(MetadataFields {
            title: Some("帧模式测试".to_string()),
            ..MetadataFields::default()
        }),
        frame_structure: Some(frame_structure),
        placement: None,
    }
}

#[test]
fn explicit_atlas_geometry_preview_and_validation() {
    let workspace = make_workspace();
    let atlas_width = 64u32;
    let atlas_height = 48u32;
    let atlas_rgba = pattern_rgba(atlas_width, atlas_height, 17);
    write_png(
        &workspace.root,
        "atlas.png",
        atlas_width,
        atlas_height,
        &atlas_rgba,
    );
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.root);

    let mut f00 = frame_spec(
        "f00",
        Some(Rect {
            x: 0,
            y: 0,
            width: 16,
            height: 8,
        }),
    );
    f00.source_file = Some(FileRole::Primary);
    let f01 = FrameSpec {
        source_file_ordinal: None,
        key: "f01".to_string(),
        source_file: Some(FileRole::Primary),
        rect: Some(Rect {
            x: 16,
            y: 0,
            width: 8,
            height: 12,
        }),
        rotated: Some(true),
        trim: Some(Rect {
            x: 4,
            y: 3,
            width: 12,
            height: 8,
        }),
        source_size: Some(Size {
            width: 20,
            height: 16,
        }),
        pivot: Some(Point { x: 10, y: 8 }),
        empty: None,
    };
    let mut f02 = frame_spec(
        "f02",
        Some(Rect {
            x: 32,
            y: 0,
            width: 4,
            height: 4,
        }),
    );
    f02.empty = Some(true);
    let spec = frame_structure(
        FrameStructureMode::Explicit,
        Some(vec![f00, f01, f02]),
        Some(vec![sequence_spec(
            "default",
            &["f00", "f01"],
            Some(5.0),
            None,
            false,
        )]),
    );
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: ImportManifest {
                    items: vec![manifest_item("atlas.png", None, spec)],
                },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("explicit plan");
    assert_eq!(plan.success_count, 1, "{:?}", plan.items[0].error);
    assert!(
        plan.items[0]
            .warnings
            .iter()
            .any(|warning| warning.code == "empty_slot_not_in_sequence")
    );
    let draft = plan.items[0].draft.as_ref().unwrap();
    assert_eq!(draft.frame_map.mode, FrameStructureMode::Explicit);
    assert_eq!(draft.frame_map.frames.len(), 3);
    assert_eq!(draft.frame_map.frames[1].rotated, Some(true));
    assert_eq!(
        draft.frame_map.frames[1].trim,
        Some(Rect {
            x: 4,
            y: 3,
            width: 12,
            height: 8
        })
    );
    assert_eq!(
        draft.frame_map.frames[1].source_size,
        Some(Size {
            width: 20,
            height: 16
        })
    );
    assert_eq!(draft.frame_map.frames[1].pivot, Some(Point { x: 10, y: 8 }));
    assert!(draft.frame_map.frames[2].empty);
    assert_eq!(draft.frame_structure_summary.cell_width, None);
    assert_eq!(draft.frame_structure_summary.cell_height, None);
    assert_eq!(draft.file_refs.len(), 1);
    assert!(draft.file_refs[0].technical_facts.is_some());

    let commit = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit")
        .job_id;
    let job = wait_job(&mut admin, &commit);
    assert_eq!(job.status, JobStatus::Succeeded);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    let asset_id = result.items[0].asset_id.clone().unwrap();
    let version_id = result.items[0].version_id.clone().unwrap();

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
    assert_eq!(asset.version.version_id, version_id);
    assert_eq!(asset.version.frame_map.mode, FrameStructureMode::Explicit);
    assert_eq!(asset.version.frame_map.frames.len(), 3);
    assert_eq!(
        asset.version.frame_map.frames[0].rect,
        Rect {
            x: 0,
            y: 0,
            width: 16,
            height: 8
        }
    );
    let frame = &asset.version.frame_map.frames[1];
    assert_eq!(frame.key, "f01");
    assert_eq!(frame.source_file, FileRole::Primary);
    assert_eq!(
        frame.rect,
        Rect {
            x: 16,
            y: 0,
            width: 8,
            height: 12
        }
    );
    assert_eq!(frame.rotated, Some(true));
    assert_eq!(
        frame.trim,
        Some(Rect {
            x: 4,
            y: 3,
            width: 12,
            height: 8
        })
    );
    assert_eq!(
        frame.source_size,
        Some(Size {
            width: 20,
            height: 16
        })
    );
    assert_eq!(frame.pivot, Some(Point { x: 10, y: 8 }));
    assert!(!frame.empty);
    assert!(asset.version.frame_map.frames[2].empty);
    assert_eq!(asset.version.frame_structure_summary.slot_count, 3);
    assert_eq!(asset.version.frame_structure_summary.empty_slot_count, 1);
    assert_eq!(asset.version.frame_structure_summary.cell_width, None);
    assert_eq!(asset.version.frame_structure_summary.cell_height, None);
    assert_eq!(
        asset.version.file_refs[0]
            .technical_facts
            .as_ref()
            .unwrap()
            .source_width,
        64
    );

    let manifest = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("f01".to_string()),
            frame_selector: None,
            background: Some(PreviewBackground::Light),
            columns: None,
        })
        .expect("explicit frame preview");
    assert_eq!(manifest.frames.len(), 1);
    let preview = &manifest.frames[0];
    assert_eq!(preview.frame_key, "f01");
    assert_eq!(
        preview.source_rect,
        Rect {
            x: 16,
            y: 0,
            width: 8,
            height: 12
        }
    );
    assert_eq!(preview.preview_rect.width, 20);
    assert_eq!(preview.preview_rect.height, 16);
    assert_eq!(preview.source_file, Some(FileRole::Primary));
    assert_eq!(preview.rotated, Some(true));
    assert_eq!(
        preview.trim,
        Some(Rect {
            x: 4,
            y: 3,
            width: 12,
            height: 8
        })
    );
    assert_eq!(
        preview.source_size,
        Some(Size {
            width: 20,
            height: 16
        })
    );
    assert_eq!(preview.pivot, Some(Point { x: 10, y: 8 }));
    let expected_canvas = compose_expected_canvas(
        &atlas_rgba,
        atlas_width,
        Rect {
            x: 16,
            y: 0,
            width: 8,
            height: 12,
        },
        true,
        Some(Rect {
            x: 4,
            y: 3,
            width: 12,
            height: 8,
        }),
        20,
        16,
    );
    assert_eq!(
        preview.pixel_sha256,
        shiori_core::process::auth::sha256_hex(&expected_canvas)
    );

    let read = admin
        .previews_read(&PreviewReadParams {
            preview_id: manifest.preview_id.clone(),
            max_size: None,
        })
        .expect("read explicit preview");
    let png_bytes = base64::engine::general_purpose::STANDARD
        .decode(&read.data_base64)
        .unwrap();
    let (png_width, png_height, png_rgba) = decode_png_rgba(&png_bytes);
    assert_eq!((png_width, png_height), (manifest.width, manifest.height));
    let rect = preview.preview_rect;
    // Untrimmed area stays the light background.
    assert_eq!(
        pixel_at(&png_rgba, png_width, rect.x, rect.y),
        [0xF5, 0xF5, 0xF5, 255]
    );
    assert_eq!(
        pixel_at(&png_rgba, png_width, rect.x + 19, rect.y + 15),
        [0xF5, 0xF5, 0xF5, 255]
    );
    // Content starts at the trim origin and was rotated 90 degrees clockwise.
    for (dx, dy) in [(0u32, 0u32), (11, 7), (5, 4)] {
        let source_x = 16 + dy;
        let source_y = 11 - dx;
        let expected = pixel_at(&atlas_rgba, atlas_width, source_x, source_y);
        let actual = pixel_at(&png_rgba, png_width, rect.x + 4 + dx, rect.y + 3 + dy);
        assert_eq!(actual, expected, "rotated content ({dx},{dy})");
    }
    // Empty slot is retained in slot_overlay.
    let overlay = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::SlotOverlay,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("slot overlay");
    assert_eq!(overlay.frames.len(), 3);
    assert!(overlay.frames[2].empty);

    // Validation errors for explicit mode and sequence timing.
    let mut items = Vec::new();
    // 0: out-of-bounds rect
    items.push(manifest_item(
        "atlas.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![frame_spec(
                "f00",
                Some(Rect {
                    x: 60,
                    y: 40,
                    width: 8,
                    height: 12,
                }),
            )]),
            Some(vec![sequence_spec(
                "default",
                &["f00"],
                Some(5.0),
                None,
                false,
            )]),
        ),
    ));
    // 1: missing file role
    let mut missing_role = frame_spec(
        "f00",
        Some(Rect {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
        }),
    );
    missing_role.source_file = Some(FileRole::Attachment);
    items.push(manifest_item(
        "atlas.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![missing_role]),
            Some(vec![sequence_spec(
                "default",
                &["f00"],
                Some(5.0),
                None,
                false,
            )]),
        ),
    ));
    // 2: duplicate key
    items.push(manifest_item(
        "atlas.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![
                frame_spec(
                    "dup",
                    Some(Rect {
                        x: 0,
                        y: 0,
                        width: 4,
                        height: 4,
                    }),
                ),
                frame_spec(
                    "dup",
                    Some(Rect {
                        x: 4,
                        y: 0,
                        width: 4,
                        height: 4,
                    }),
                ),
            ]),
            Some(vec![sequence_spec(
                "default",
                &["dup"],
                Some(5.0),
                None,
                false,
            )]),
        ),
    ));
    // 3: duration length mismatch
    items.push(manifest_item(
        "atlas.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![frame_spec(
                "f00",
                Some(Rect {
                    x: 0,
                    y: 0,
                    width: 4,
                    height: 4,
                }),
            )]),
            Some(vec![sequence_spec(
                "default",
                &["f00"],
                None,
                Some(vec![100, 200]),
                false,
            )]),
        ),
    ));
    // 4: zero duration
    items.push(manifest_item(
        "atlas.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![
                frame_spec(
                    "f00",
                    Some(Rect {
                        x: 0,
                        y: 0,
                        width: 4,
                        height: 4,
                    }),
                ),
                frame_spec(
                    "f01",
                    Some(Rect {
                        x: 4,
                        y: 0,
                        width: 4,
                        height: 4,
                    }),
                ),
            ]),
            Some(vec![sequence_spec(
                "default",
                &["f00", "f01"],
                None,
                Some(vec![100, 0]),
                false,
            )]),
        ),
    ));
    // 5: both timings
    items.push(manifest_item(
        "atlas.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![frame_spec(
                "f00",
                Some(Rect {
                    x: 0,
                    y: 0,
                    width: 4,
                    height: 4,
                }),
            )]),
            Some(vec![sequence_spec(
                "default",
                &["f00"],
                Some(10.0),
                Some(vec![100]),
                false,
            )]),
        ),
    ));
    // 6: neither timing
    items.push(manifest_item(
        "atlas.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![frame_spec(
                "f00",
                Some(Rect {
                    x: 0,
                    y: 0,
                    width: 4,
                    height: 4,
                }),
            )]),
            Some(vec![sequence_spec("default", &["f00"], None, None, false)]),
        ),
    ));
    // 7: trim size mismatch
    let mut trim_mismatch = frame_spec(
        "f00",
        Some(Rect {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        }),
    );
    trim_mismatch.trim = Some(Rect {
        x: 0,
        y: 0,
        width: 4,
        height: 4,
    });
    items.push(manifest_item(
        "atlas.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![trim_mismatch]),
            Some(vec![sequence_spec(
                "default",
                &["f00"],
                Some(5.0),
                None,
                false,
            )]),
        ),
    ));
    // 8: trim out of bounds
    let mut trim_bounds = frame_spec(
        "f00",
        Some(Rect {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        }),
    );
    trim_bounds.trim = Some(Rect {
        x: 4,
        y: 4,
        width: 8,
        height: 8,
    });
    items.push(manifest_item(
        "atlas.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![trim_bounds]),
            Some(vec![sequence_spec(
                "default",
                &["f00"],
                Some(5.0),
                None,
                false,
            )]),
        ),
    ));
    // 9: pivot out of bounds
    let mut pivot_bounds = frame_spec(
        "f00",
        Some(Rect {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        }),
    );
    pivot_bounds.source_size = Some(Size {
        width: 10,
        height: 10,
    });
    pivot_bounds.pivot = Some(Point { x: 11, y: 0 });
    items.push(manifest_item(
        "atlas.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![pivot_bounds]),
            Some(vec![sequence_spec(
                "default",
                &["f00"],
                Some(5.0),
                None,
                false,
            )]),
        ),
    ));
    // 10: invalid primary role in files
    items.push(manifest_item(
        "atlas.png",
        Some(vec![FileSpec {
            role: FileRole::Primary,
            source: "atlas.png".to_string(),
            name: None,
        }]),
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![frame_spec(
                "f00",
                Some(Rect {
                    x: 0,
                    y: 0,
                    width: 4,
                    height: 4,
                }),
            )]),
            Some(vec![sequence_spec(
                "default",
                &["f00"],
                Some(5.0),
                None,
                false,
            )]),
        ),
    ));
    // 11: unknown source file ordinal (repeated roles are valid)
    let mut bad_ordinal = frame_spec(
        "f00",
        Some(Rect {
            x: 0,
            y: 0,
            width: 4,
            height: 4,
        }),
    );
    bad_ordinal.source_file = Some(FileRole::Attachment);
    bad_ordinal.source_file_ordinal = Some(1);
    items.push(manifest_item(
        "atlas.png",
        Some(vec![FileSpec {
            role: FileRole::Attachment,
            source: "atlas.png".to_string(),
            name: None,
        }]),
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![bad_ordinal]),
            Some(vec![sequence_spec(
                "default",
                &["f00"],
                Some(5.0),
                None,
                false,
            )]),
        ),
    ));
    let errors = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest: ImportManifest { items },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("invalid plan");
    assert_eq!(errors.failure_count, 12);
    let error = |index: usize| errors.items[index].error.as_ref().unwrap();

    let bounds = error(0);
    assert_eq!(bounds.code, ErrorCode::InvalidRequest);
    assert_eq!(bounds.details["reason"], json!("frame_out_of_bounds"));
    assert_eq!(bounds.details["slot_index"], json!(0));
    assert_eq!(bounds.details["frame_key"], json!("f00"));
    assert_eq!(bounds.details["source_file"], json!("primary"));
    assert_eq!(bounds.details["source_width"], json!(64));
    assert_eq!(bounds.details["source_height"], json!(48));

    let missing = error(1);
    assert_eq!(missing.details["reason"], json!("unknown_source_file"));
    assert_eq!(missing.details["source_file"], json!("attachment"));
    assert_eq!(missing.details["frame_key"], json!("f00"));

    let duplicate = error(2);
    assert_eq!(duplicate.details["reason"], json!("duplicate_frame_key"));
    assert_eq!(duplicate.details["frame_key"], json!("dup"));
    assert_eq!(duplicate.details["slot_index"], json!(1));

    let length = error(3);
    assert_eq!(
        length.details["reason"],
        json!("frame_durations_length_mismatch")
    );
    assert_eq!(length.details["expected"], json!(1));
    assert_eq!(length.details["actual"], json!(2));
    assert_eq!(length.details["sequence_index"], json!(0));

    let zero = error(4);
    assert_eq!(zero.details["reason"], json!("invalid_frame_duration"));
    assert_eq!(zero.details["position"], json!(1));

    assert_eq!(error(5).details["reason"], json!("timing_conflict"));
    assert_eq!(error(6).details["reason"], json!("timing_required"));
    assert_eq!(error(7).details["reason"], json!("trim_size_mismatch"));
    assert_eq!(error(8).details["reason"], json!("trim_out_of_bounds"));
    assert_eq!(error(9).details["reason"], json!("pivot_out_of_bounds"));
    assert_eq!(error(10).details["reason"], json!("invalid_file_role"));
    assert_eq!(error(11).details["reason"], json!("unknown_source_file"));
    assert_eq!(error(11).details["source_file"], json!("attachment"));
    assert_eq!(error(11).details["source_file_ordinal"], json!(1));

    proc.stop();
}

#[test]
fn multiple_named_sequences_and_same_sequence_filters() {
    let workspace = make_workspace();
    samples::write_sample_tree(&workspace.root).expect("write samples");
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.root);
    let spec = FrameStructureSpec {
        mode: FrameStructureMode::Grid,
        grid: Some(samples::grid_spec()),
        empty_keys: Some(vec![samples::ATLAS_EMPTY_KEY.to_string()]),
        frames: None,
        sequences: Some(vec![
            SequenceSpec {
                name: "default".to_string(),
                frames: (0..=6).map(|index| format!("f{index:02}")).collect(),
                fps: Some(24.0),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            },
            SequenceSpec {
                name: "dense".to_string(),
                frames: (0..=7).map(|index| format!("f{index:02}")).collect(),
                fps: Some(12.0),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            },
        ]),
    };
    let item = ImportManifestItem {
        source: "a/upward_burst.png".to_string(),
        files: None,
        metadata: Some(MetadataFields {
            title: Some("多序列测试".to_string()),
            ..MetadataFields::default()
        }),
        frame_structure: Some(spec),
        placement: None,
    };
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: ImportManifest { items: vec![item] },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("multi sequence plan");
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
    assert_eq!(asset.version.sequences.len(), 2);
    assert_eq!(asset.version.default_sequence.as_deref(), Some("default"));
    assert_eq!(asset.version.sequences[0].name, "default");
    assert_eq!(asset.version.sequences[0].fps, Some(24.0));
    assert_eq!(asset.version.sequences[1].name, "dense");
    assert_eq!(asset.version.sequences[1].fps, Some(12.0));
    let summary = &asset.version.frame_structure_summary;
    assert_eq!(summary.playback_frame_count, Some(7));
    assert_eq!(summary.fps, Some(24.0));
    assert_eq!(summary.loop_play, Some(false));
    assert_eq!(summary.total_duration_ms, Some(7.0 * 1000.0 / 24.0));
    assert_eq!(summary.default_sequence.as_deref(), Some("default"));

    let search = |admin: &mut ApiClient, filters: SearchFilters| {
        admin
            .assets_search(&SearchParams {
                query: None,
                filters,
                limit: None,
                cursor: None,
                preview: None,
                result_level: None,
            })
            .expect("search")
    };
    // No single sequence has 7 frames at 12 FPS.
    let excluded = search(
        &mut admin,
        SearchFilters {
            playback_frame_count: Some(7),
            fps: Some(12.0),
            loop_play: Some(false),
            ..SearchFilters::default()
        },
    );
    assert!(excluded.items.iter().all(|card| card.asset_id != asset_id));
    let combined = search(
        &mut admin,
        SearchFilters {
            playback_frame_count: Some(7),
            fps: Some(24.0),
            loop_play: Some(false),
            ..SearchFilters::default()
        },
    );
    assert_eq!(combined.items.len(), 1);
    assert_eq!(combined.items[0].asset_id, asset_id);
    assert_eq!(
        combined.items[0].matched_sequence.as_deref(),
        Some("default")
    );
    assert_eq!(combined.items[0].facts.frame_durations_ms, None);
    assert_eq!(
        combined.items[0].facts.total_duration_ms,
        Some(7.0 * 1000.0 / 24.0)
    );
    let matched_dense = search(
        &mut admin,
        SearchFilters {
            playback_frame_count: Some(8),
            fps: Some(12.0),
            loop_play: Some(false),
            ..SearchFilters::default()
        },
    );
    assert_eq!(matched_dense.items.len(), 1);
    assert_eq!(
        matched_dense.items[0].matched_sequence.as_deref(),
        Some("dense")
    );

    proc.stop();
}

#[test]
fn files_mode_multifile_sequence_atlas_and_bounds() {
    let workspace = make_workspace();
    let seq0 = pattern_rgba(8, 8, 1);
    let seq1 = pattern_rgba(8, 8, 2);
    let mut seq2 = pattern_rgba(8, 8, 3);
    // Make one transparent pixel so per-file facts and preview blending differ.
    seq2[3] = 0;
    let page1 = pattern_rgba(32, 16, 4);
    let page2 = pattern_rgba(16, 16, 5);
    write_png(&workspace.root, "seq/0.png", 8, 8, &seq0);
    write_png(&workspace.root, "seq/1.png", 8, 8, &seq1);
    write_png(&workspace.root, "seq/2.png", 8, 8, &seq2);
    write_png(&workspace.root, "atlas/page1.png", 32, 16, &page1);
    write_png(&workspace.root, "atlas/page2.png", 16, 16, &page2);

    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.root);

    let mut k0 = frame_spec("k0", None);
    k0.source_file = Some(FileRole::Primary);
    let mut k1 = frame_spec("k1", None);
    k1.source_file = Some(FileRole::Attachment);
    let mut k2 = frame_spec("k2", None);
    k2.source_file = Some(FileRole::Texture);
    let sequence_item = manifest_item(
        "seq/0.png",
        Some(vec![
            FileSpec {
                role: FileRole::Attachment,
                source: "seq/1.png".to_string(),
                name: Some("frame1.png".to_string()),
            },
            FileSpec {
                role: FileRole::Texture,
                source: "seq/2.png".to_string(),
                name: None,
            },
        ]),
        frame_structure(
            FrameStructureMode::Files,
            Some(vec![k0, k1, k2]),
            Some(vec![sequence_spec(
                "default",
                &["k0", "k1", "k2"],
                None,
                Some(vec![50, 75, 125]),
                true,
            )]),
        ),
    );
    let mut p0 = frame_spec(
        "p0",
        Some(Rect {
            x: 0,
            y: 0,
            width: 16,
            height: 16,
        }),
    );
    p0.source_file = Some(FileRole::Primary);
    let mut p1 = frame_spec(
        "p1",
        Some(Rect {
            x: 16,
            y: 0,
            width: 16,
            height: 16,
        }),
    );
    p1.source_file = Some(FileRole::Primary);
    let mut p2 = frame_spec("p2", None);
    p2.source_file = Some(FileRole::Attachment);
    let atlas_item = manifest_item(
        "atlas/page1.png",
        Some(vec![FileSpec {
            role: FileRole::Attachment,
            source: "atlas/page2.png".to_string(),
            name: None,
        }]),
        frame_structure(
            FrameStructureMode::Files,
            Some(vec![p0, p1, p2]),
            Some(vec![sequence_spec(
                "default",
                &["p0", "p1", "p2"],
                Some(8.0),
                None,
                true,
            )]),
        ),
    );
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: ImportManifest {
                    items: vec![sequence_item, atlas_item],
                },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("files plan");
    assert_eq!(plan.success_count, 2, "{:?}", plan.items);
    let seq_draft = plan.items[0].draft.as_ref().unwrap();
    assert_eq!(seq_draft.file_refs.len(), 3);
    assert_eq!(seq_draft.file_refs[1].name, "frame1.png");
    assert_eq!(seq_draft.file_refs[2].name, "2.png");
    assert_eq!(
        seq_draft.file_refs[2]
            .technical_facts
            .as_ref()
            .unwrap()
            .transparent_pixel_count,
        1
    );
    let atlas_draft = plan.items[1].draft.as_ref().unwrap();
    assert_eq!(atlas_draft.frame_map.mode, FrameStructureMode::Files);
    assert_eq!(
        atlas_draft.frame_map.frames[2].rect,
        Rect {
            x: 0,
            y: 0,
            width: 16,
            height: 16
        }
    );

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
    assert_eq!(job.status, JobStatus::Succeeded);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    let seq_asset_id = result.items[0].asset_id.clone().unwrap();
    let atlas_asset_id = result.items[1].asset_id.clone().unwrap();

    let seq_asset = get_asset(&mut admin, &seq_asset_id);
    let seq_version = &seq_asset.version;
    assert_eq!(seq_version.file_refs.len(), 3);
    assert_eq!(seq_version.file_refs[0].role, FileRole::Primary);
    assert_eq!(seq_version.file_refs[0].name, "0.png");
    assert_eq!(seq_version.file_refs[1].role, FileRole::Attachment);
    assert_eq!(seq_version.file_refs[1].name, "frame1.png");
    assert_eq!(seq_version.file_refs[2].role, FileRole::Texture);
    assert_eq!(seq_version.file_refs[2].name, "2.png");
    let seq0_facts = seq_version.file_refs[0].technical_facts.as_ref().unwrap();
    assert_eq!(seq0_facts.source_width, 8);
    assert_eq!(seq0_facts.source_height, 8);
    assert_eq!(seq0_facts.transparent_pixel_count, 0);
    let seq2_facts = seq_version.file_refs[2].technical_facts.as_ref().unwrap();
    assert_eq!(seq2_facts.transparent_pixel_count, 1);
    assert!(!seq2_facts.is_fully_opaque);
    assert_eq!(seq_version.technical_facts, *seq0_facts);
    assert_eq!(seq_version.frame_map.mode, FrameStructureMode::Files);
    assert_eq!(seq_version.frame_map.frames.len(), 3);
    assert_eq!(
        seq_version.frame_map.frames[1].source_file,
        FileRole::Attachment
    );
    assert_eq!(
        seq_version.frame_map.frames[1].rect,
        Rect {
            x: 0,
            y: 0,
            width: 8,
            height: 8
        }
    );
    assert_eq!(seq_version.frame_structure_summary.cell_width, Some(8));
    assert_eq!(seq_version.frame_structure_summary.cell_height, Some(8));
    assert_eq!(
        seq_version.sequences[0].frame_durations_ms,
        Some(vec![50, 75, 125])
    );
    assert_eq!(seq_version.sequences[0].fps, None);
    assert_eq!(
        seq_version.frame_structure_summary.total_duration_ms,
        Some(250.0)
    );

    let seq_bytes = [
        fs::read(workspace.root.join("seq/0.png")).unwrap(),
        fs::read(workspace.root.join("seq/1.png")).unwrap(),
        fs::read(workspace.root.join("seq/2.png")).unwrap(),
    ];
    let roles = [FileRole::Primary, FileRole::Attachment, FileRole::Texture];
    let names = ["0.png", "frame1.png", "2.png"];
    for (index, role) in roles.iter().enumerate() {
        let content = admin
            .content_read(&ContentReadParams {
                ordinal: None,
                asset_id: seq_asset_id.clone(),
                version_id: None,
                file_role: Some(*role),
                offset: None,
                max_bytes: None,
            })
            .expect("content.read role");
        assert_eq!(content.file_role, *role);
        assert_eq!(content.name, names[index]);
        assert_eq!(
            content.sha256,
            shiori_core::process::auth::sha256_hex(&seq_bytes[index])
        );
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(&content.data_base64)
            .unwrap();
        assert_eq!(decoded, seq_bytes[index]);
    }
    let missing_role = expect_api_error(admin.content_read(&ContentReadParams {
        ordinal: None,
        asset_id: seq_asset_id.clone(),
        version_id: None,
        file_role: Some(FileRole::Other),
        offset: None,
        max_bytes: None,
    }));
    assert_eq!(missing_role.code, ErrorCode::NotFound);

    let seq_manifest = admin
        .previews_get(&PreviewsGetParams {
            asset_id: seq_asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("sequence filmstrip");
    assert_eq!(seq_manifest.frames.len(), 3);
    assert_eq!(seq_manifest.frames[0].time_ms, Some(0.0));
    assert_eq!(seq_manifest.frames[1].time_ms, Some(50.0));
    assert_eq!(seq_manifest.frames[2].time_ms, Some(125.0));
    assert_eq!(seq_manifest.frames[0].source_file, Some(FileRole::Primary));
    assert_eq!(
        seq_manifest.frames[1].source_file,
        Some(FileRole::Attachment)
    );
    assert_eq!(seq_manifest.frames[2].source_file, Some(FileRole::Texture));
    assert_eq!(
        seq_manifest.frames[0].pixel_sha256,
        shiori_core::process::auth::sha256_hex(&seq0)
    );
    assert_eq!(
        seq_manifest.frames[1].pixel_sha256,
        shiori_core::process::auth::sha256_hex(&seq1)
    );
    assert_eq!(
        seq_manifest.frames[2].pixel_sha256,
        shiori_core::process::auth::sha256_hex(&seq2)
    );
    let seq_read = admin
        .previews_read(&PreviewReadParams {
            preview_id: seq_manifest.preview_id.clone(),
            max_size: None,
        })
        .expect("read sequence filmstrip");
    let seq_png = base64::engine::general_purpose::STANDARD
        .decode(&seq_read.data_base64)
        .unwrap();
    let (sw, _sh, seq_png_rgba) = decode_png_rgba(&seq_png);
    assert_eq!(
        pixel_at(
            &seq_png_rgba,
            sw,
            seq_manifest.frames[0].preview_rect.x,
            seq_manifest.frames[0].preview_rect.y
        ),
        pixel_at(&seq0, 8, 0, 0)
    );
    assert_eq!(
        pixel_at(
            &seq_png_rgba,
            sw,
            seq_manifest.frames[2].preview_rect.x,
            seq_manifest.frames[2].preview_rect.y
        ),
        [0x20, 0x20, 0x20, 255]
    );

    let atlas_asset = get_asset(&mut admin, &atlas_asset_id);
    let atlas_version = &atlas_asset.version;
    assert_eq!(atlas_version.file_refs.len(), 2);
    assert_eq!(atlas_version.file_refs[1].role, FileRole::Attachment);
    assert_eq!(atlas_version.frame_map.frames.len(), 3);
    assert_eq!(
        atlas_version.frame_map.frames[2].source_file,
        FileRole::Attachment
    );
    assert_eq!(
        atlas_version.frame_map.frames[2].rect,
        Rect {
            x: 0,
            y: 0,
            width: 16,
            height: 16
        }
    );
    let atlas_manifest = admin
        .previews_get(&PreviewsGetParams {
            asset_id: atlas_asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("atlas filmstrip");
    assert_eq!(atlas_manifest.frames.len(), 3);
    assert_eq!(
        atlas_manifest.frames[0].pixel_sha256,
        raw_crop_sha256(
            &page1,
            32,
            Rect {
                x: 0,
                y: 0,
                width: 16,
                height: 16
            }
        )
    );
    assert_eq!(
        atlas_manifest.frames[1].pixel_sha256,
        raw_crop_sha256(
            &page1,
            32,
            Rect {
                x: 16,
                y: 0,
                width: 16,
                height: 16
            }
        )
    );
    assert_eq!(
        atlas_manifest.frames[2].pixel_sha256,
        shiori_core::process::auth::sha256_hex(&page2)
    );
    assert_eq!(
        atlas_manifest.frames[2].source_file,
        Some(FileRole::Attachment)
    );
    let atlas_frame_preview = admin
        .previews_get(&PreviewsGetParams {
            asset_id: atlas_asset_id,
            version_id: None,
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: Some("p2".to_string()),
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("atlas attachment frame preview");
    assert_eq!(
        atlas_frame_preview.frames[0].pixel_sha256,
        shiori_core::process::auth::sha256_hex(&page2)
    );
    let atlas_read = admin
        .previews_read(&PreviewReadParams {
            preview_id: atlas_frame_preview.preview_id.clone(),
            max_size: None,
        })
        .expect("read attachment frame");
    let atlas_png = base64::engine::general_purpose::STANDARD
        .decode(&atlas_read.data_base64)
        .unwrap();
    let (aw, _ah, atlas_png_rgba) = decode_png_rgba(&atlas_png);
    let rect = atlas_frame_preview.frames[0].preview_rect;
    assert_eq!(
        pixel_at(&atlas_png_rgba, aw, rect.x, rect.y),
        pixel_at(&page2, 16, 0, 0)
    );

    // Per-file bounds validation for files mode.
    let mut bad = frame_spec(
        "bad",
        Some(Rect {
            x: 8,
            y: 8,
            width: 16,
            height: 16,
        }),
    );
    bad.source_file = Some(FileRole::Attachment);
    let invalid_plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                manifest: ImportManifest {
                    items: vec![manifest_item(
                        "atlas/page1.png",
                        Some(vec![FileSpec {
                            role: FileRole::Attachment,
                            source: "atlas/page2.png".to_string(),
                            name: None,
                        }]),
                        frame_structure(
                            FrameStructureMode::Files,
                            Some(vec![bad]),
                            Some(vec![sequence_spec(
                                "default",
                                &["bad"],
                                Some(5.0),
                                None,
                                false,
                            )]),
                        ),
                    )],
                },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("bounds plan");
    let error = invalid_plan.items[0].error.as_ref().unwrap();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.details["reason"], json!("frame_out_of_bounds"));
    assert_eq!(error.details["source_file"], json!("attachment"));
    assert_eq!(error.details["source_width"], json!(16));
    assert_eq!(error.details["source_height"], json!(16));
    assert_eq!(error.details["frame_key"], json!("bad"));

    proc.stop();
}

#[test]
fn frame_durations_timing_fingerprint_and_replace_content() {
    let workspace = make_workspace();
    samples::write_sample_tree(&workspace.root).expect("write samples");
    let seq0_rgba = pattern_rgba(8, 8, 21);
    let seq1_rgba = pattern_rgba(8, 8, 22);
    write_png(&workspace.root, "seq/0.png", 8, 8, &seq0_rgba);
    write_png(&workspace.root, "seq/1.png", 8, 8, &seq1_rgba);
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.root);

    // Durations-only sequence: time_ms, summary and fingerprint.
    let spec = frame_structure(
        FrameStructureMode::Grid,
        None,
        Some(vec![sequence_spec(
            "timed",
            &["f00", "f01", "f02"],
            None,
            Some(vec![100, 250, 400]),
            true,
        )]),
    );
    let mut grid_spec = spec;
    grid_spec.grid = Some(samples::grid_spec());
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: ImportManifest {
                    items: vec![manifest_item("a/upward_burst.png", None, grid_spec)],
                },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("timed plan");
    assert_eq!(plan.success_count, 1, "{:?}", plan.items[0].error);
    let draft = plan.items[0].draft.as_ref().unwrap();
    assert_eq!(draft.sequences[0].fps, None);
    assert_eq!(
        draft.sequences[0].frame_durations_ms,
        Some(vec![100, 250, 400])
    );
    assert_eq!(draft.frame_structure_summary.fps, None);
    assert_eq!(
        draft.frame_structure_summary.frame_durations_ms,
        Some(vec![100, 250, 400])
    );
    assert_eq!(draft.frame_structure_summary.total_duration_ms, Some(750.0));
    let job_id = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("commit timed")
        .job_id;
    let job = wait_job(&mut admin, &job_id);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    let timed_asset_id = result.items[0].asset_id.clone().unwrap();
    let timed_version_id = result.items[0].version_id.clone().unwrap();
    let timed_asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: timed_asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get timed")
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(
        timed_asset
            .version
            .frame_structure_summary
            .total_duration_ms,
        Some(750.0)
    );
    assert_eq!(
        timed_asset
            .version
            .frame_structure_summary
            .frame_durations_ms,
        Some(vec![100, 250, 400])
    );

    let filmstrip = admin
        .previews_get(&PreviewsGetParams {
            asset_id: timed_asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("timed filmstrip");
    assert_eq!(filmstrip.sequence.as_deref(), Some("timed"));
    assert_eq!(filmstrip.frames.len(), 3);
    assert_eq!(filmstrip.frames[0].time_ms, Some(0.0));
    assert_eq!(filmstrip.frames[1].time_ms, Some(100.0));
    assert_eq!(filmstrip.frames[2].time_ms, Some(350.0));
    let blob_sha = &timed_asset.version.technical_facts.sha256;
    let fingerprint_text = format!(
        "shiori-frame-fingerprint-v1\n{blob_sha}\n{timed_version_id}\nf01\nx=64;y=0;width=64;height=64\ntimed\nf00,f01,f02\nms=100,250,400\ntrue"
    );
    let expected_fingerprint = format!(
        "fp1_{}",
        shiori_core::process::auth::sha256_hex(fingerprint_text.as_bytes())
    );
    assert_eq!(filmstrip.frames[1].fingerprint, expected_fingerprint);

    // Replace content with files mode, explicit duration sequence and dry_run.
    let base_item = manifest_item(
        "seq/0.png",
        None,
        frame_structure(FrameStructureMode::Single, None, None),
    );
    let base_plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: ImportManifest {
                    items: vec![base_item],
                },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("base plan");
    let base_job = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: base_plan.draft_id,
            },
            None,
        )
        .expect("base commit")
        .job_id;
    let base_job = wait_job(&mut admin, &base_job);
    let JobResult::ImportCommit(base_result) = base_job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    let base_asset_id = base_result.items[0].asset_id.clone().unwrap();
    let base_version_id = base_result.items[0].version_id.clone().unwrap();

    let mut k0 = frame_spec("k0", None);
    k0.source_file = Some(FileRole::Primary);
    let mut k1 = frame_spec("k1", None);
    k1.source_file = Some(FileRole::Attachment);
    let replace_structure = frame_structure(
        FrameStructureMode::Files,
        Some(vec![k0, k1]),
        Some(vec![sequence_spec(
            "default",
            &["k0", "k1"],
            None,
            Some(vec![100, 200]),
            false,
        )]),
    );
    let replace_params = ReplaceContentParams {
        asset_id: base_asset_id.clone(),
        expected_version: base_version_id.clone(),
        root_id: Some(root_id.clone()),
        source: "seq/0.png".to_string(),
        files: Some(vec![FileSpec {
            role: FileRole::Attachment,
            source: "seq/1.png".to_string(),
            name: Some("second.png".to_string()),
        }]),
        frame_structure: Some(replace_structure.clone()),
        dry_run: Some(true),
        upload_id: None,
        reuse_frame_structure: None,
    };
    let dry = admin
        .assets_replace_content(&replace_params, None)
        .expect("replace dry run");
    assert!(dry.dry_run);
    assert!(!dry.applied);
    assert_eq!(dry.current_version_id, base_version_id);
    let plan_version = dry.plan.as_ref().expect("dry run plan");
    assert_eq!(plan_version.file_refs.len(), 2);
    assert_eq!(plan_version.file_refs[1].role, FileRole::Attachment);
    assert_eq!(plan_version.file_refs[1].name, "second.png");
    assert_eq!(plan_version.frame_map.mode, FrameStructureMode::Files);
    assert_eq!(
        plan_version.frame_structure_summary.total_duration_ms,
        Some(300.0)
    );

    let mut apply_params = replace_params;
    apply_params.dry_run = Some(false);
    let applied = admin
        .assets_replace_content(&apply_params, Some("replace-files-mode"))
        .expect("replace apply");
    assert!(applied.applied);
    assert_eq!(applied.previous_version_id, base_version_id);
    let new_version_id = applied.new_version_id.clone().unwrap();
    let version = applied.version.as_ref().expect("version");
    assert_eq!(version.version_number, 2);
    assert_eq!(version.file_refs.len(), 2);
    assert_eq!(version.file_refs[1].role, FileRole::Attachment);
    assert_eq!(version.frame_map.mode, FrameStructureMode::Files);
    assert_eq!(
        version.sequences[0].frame_durations_ms,
        Some(vec![100, 200])
    );
    assert!(
        version
            .file_refs
            .iter()
            .all(|file_ref| file_ref.technical_facts.is_some())
    );

    let attachment_bytes = fs::read(workspace.root.join("seq/1.png")).unwrap();
    let content = admin
        .content_read(&ContentReadParams {
            ordinal: None,
            asset_id: base_asset_id.clone(),
            version_id: Some(new_version_id.clone()),
            file_role: Some(FileRole::Attachment),
            offset: None,
            max_bytes: None,
        })
        .expect("content new attachment");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(&content.data_base64)
            .unwrap(),
        attachment_bytes
    );
    let preview = admin
        .previews_get(&PreviewsGetParams {
            asset_id: base_asset_id.clone(),
            version_id: Some(new_version_id.clone()),
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("new version filmstrip");
    assert_eq!(preview.frames.len(), 2);
    assert_eq!(
        preview.frames[0].pixel_sha256,
        shiori_core::process::auth::sha256_hex(&seq0_rgba)
    );
    assert_eq!(
        preview.frames[1].pixel_sha256,
        shiori_core::process::auth::sha256_hex(&seq1_rgba)
    );
    // Old version remains readable.
    let old_asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: base_asset_id.clone(),
                version_id: Some(base_version_id),
            }],
            include_suggestions: None,
        })
        .expect("old version get")
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(old_asset.version.version_number, 1);
    assert_eq!(old_asset.version.frame_map.mode, FrameStructureMode::Single);

    let invalid_files = expect_api_error(admin.assets_replace_content(
        &ReplaceContentParams {
            asset_id: base_asset_id,
            expected_version: new_version_id,
            root_id: Some(root_id),
            source: "seq/0.png".to_string(),
            files: Some(vec![FileSpec {
                role: FileRole::Primary,
                source: "seq/1.png".to_string(),
                name: None,
            }]),
            frame_structure: Some(replace_structure),
            dry_run: Some(true),
            upload_id: None,
            reuse_frame_structure: None,
        },
        None,
    ));
    assert_eq!(invalid_files.code, ErrorCode::InvalidRequest);
    assert_eq!(invalid_files.details["reason"], json!("invalid_file_role"));

    proc.stop();
}

#[test]
fn hold_duplicate_empty_frame_playback_and_search_semantics() {
    let workspace = make_workspace();
    let rgba = pattern_rgba(16, 16, 77);
    write_png(&workspace.root, "hold/source.png", 16, 16, &rgba);
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.root);

    let h0 = frame_spec(
        "h0",
        Some(Rect {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        }),
    );
    // Empty frame points at opaque source pixels to prove source pixels are ignored.
    let mut h1 = frame_spec(
        "h1",
        Some(Rect {
            x: 8,
            y: 0,
            width: 8,
            height: 8,
        }),
    );
    h1.empty = Some(true);
    let spec = frame_structure(
        FrameStructureMode::Explicit,
        Some(vec![h0, h1]),
        Some(vec![sequence_spec(
            "default",
            &["h0", "h1", "h0"],
            None,
            Some(vec![100, 150, 200]),
            false,
        )]),
    );
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: ImportManifest {
                    items: vec![manifest_item("hold/source.png", None, spec)],
                },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("hold plan");
    assert_eq!(plan.success_count, 1, "{:?}", plan.items[0].error);
    let draft = plan.items[0].draft.as_ref().unwrap();
    assert_eq!(draft.frame_structure_summary.slot_count, 2);
    assert_eq!(draft.frame_structure_summary.empty_slot_count, 1);
    assert_eq!(draft.frame_structure_summary.playback_frame_count, Some(3));
    assert_eq!(
        draft.frame_structure_summary.frame_durations_ms,
        Some(vec![100, 150, 200])
    );
    assert_eq!(draft.frame_structure_summary.total_duration_ms, Some(450.0));
    let job_id = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("hold commit")
        .job_id;
    let job = wait_job(&mut admin, &job_id);
    assert_eq!(job.status, JobStatus::Succeeded);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    let asset_id = result.items[0].asset_id.clone().unwrap();
    let asset = get_asset(&mut admin, &asset_id);
    assert_eq!(
        asset.version.frame_structure_summary.playback_frame_count,
        Some(3)
    );

    let manifest = admin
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
        .expect("hold filmstrip");
    assert_eq!(manifest.frames.len(), 3);
    assert_eq!(manifest.frames[0].label, 1);
    assert_eq!(manifest.frames[1].label, 2);
    assert_eq!(manifest.frames[2].label, 3);
    assert_eq!(manifest.frames[0].frame_key, "h0");
    assert_eq!(manifest.frames[1].frame_key, "h1");
    assert_eq!(manifest.frames[2].frame_key, "h0");
    assert_eq!(manifest.frames[0].time_ms, Some(0.0));
    assert_eq!(manifest.frames[1].time_ms, Some(100.0));
    assert_eq!(manifest.frames[2].time_ms, Some(250.0));
    assert!(!manifest.frames[0].empty);
    assert!(manifest.frames[1].empty);
    assert!(!manifest.frames[2].empty);

    let h0_pixels = raw_crop_rgba(
        &rgba,
        16,
        Rect {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        },
    );
    let h0_hash = shiori_core::process::auth::sha256_hex(&h0_pixels);
    assert_eq!(manifest.frames[0].pixel_sha256, h0_hash);
    assert_eq!(manifest.frames[2].pixel_sha256, h0_hash);
    assert_eq!(
        manifest.frames[0].fingerprint,
        manifest.frames[2].fingerprint
    );
    assert_ne!(
        manifest.frames[0].fingerprint,
        manifest.frames[1].fingerprint
    );

    // Empty frame digest is over the fully transparent display canvas.
    let transparent_canvas = vec![0u8; 8 * 8 * 4];
    let empty_hash = shiori_core::process::auth::sha256_hex(&transparent_canvas);
    assert_eq!(manifest.frames[1].pixel_sha256, empty_hash);
    assert_ne!(
        manifest.frames[1].pixel_sha256,
        raw_crop_sha256(
            &rgba,
            16,
            Rect {
                x: 8,
                y: 0,
                width: 8,
                height: 8,
            }
        )
    );
    for frame in &manifest.frames {
        assert_eq!(frame.preview_rect.width, 8);
        assert_eq!(frame.preview_rect.height, 8);
    }
    assert_ne!(
        manifest.frames[0].preview_rect.x,
        manifest.frames[1].preview_rect.x
    );
    assert_ne!(
        manifest.frames[1].preview_rect.x,
        manifest.frames[2].preview_rect.x
    );

    let read = admin
        .previews_read(&PreviewReadParams {
            preview_id: manifest.preview_id.clone(),
            max_size: None,
        })
        .expect("read hold filmstrip");
    let png = base64::engine::general_purpose::STANDARD
        .decode(&read.data_base64)
        .unwrap();
    let (width, _height, png_rgba) = decode_png_rgba(&png);
    let h0_rect = manifest.frames[0].preview_rect;
    assert_eq!(
        pixel_at(&png_rgba, width, h0_rect.x, h0_rect.y),
        pixel_at(&rgba, 16, 0, 0)
    );
    // The empty cell contains only the dark background (no opaque source pixels).
    let empty_rect = manifest.frames[1].preview_rect;
    for y in 0..empty_rect.height {
        for x in 0..empty_rect.width {
            assert_eq!(
                pixel_at(&png_rgba, width, empty_rect.x + x, empty_rect.y + y),
                [0x20, 0x20, 0x20, 255],
                "empty cell ({x},{y}) must stay background"
            );
        }
    }

    // Search playback filters include the empty frame in playback_frame_count.
    let deadline = Instant::now() + Duration::from_secs(10);
    let card = loop {
        let found = admin
            .assets_search(&SearchParams {
                query: None,
                filters: SearchFilters {
                    playback_frame_count: Some(3),
                    ..SearchFilters::default()
                },
                limit: None,
                cursor: None,
                preview: None,
                result_level: None,
            })
            .expect("search")
            .items
            .into_iter()
            .find(|card| card.asset_id == asset_id);
        if let Some(card) = found {
            break card;
        }
        assert!(Instant::now() < deadline, "search index did not update");
        std::thread::sleep(Duration::from_millis(30));
    };
    assert_eq!(card.matched_sequence.as_deref(), Some("default"));
    assert_eq!(card.facts.slot_count, 2);
    assert_eq!(card.facts.empty_slot_count, 1);
    assert_eq!(card.facts.playback_frame_count, Some(3));
    assert_eq!(card.facts.frame_durations_ms, Some(vec![100, 150, 200]));
    assert_eq!(card.facts.total_duration_ms, Some(450.0));
    let excluded = admin
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters {
                playback_frame_count: Some(2),
                ..SearchFilters::default()
            },
            limit: None,
            cursor: None,
            preview: None,
            result_level: None,
        })
        .expect("search 2 frames");
    assert!(excluded.items.iter().all(|item| item.asset_id != asset_id));

    proc.stop();
}

#[test]
fn rotated_false_normalizes_to_omitted() {
    use shiori_core::assets::frames::{SourceFileInfo, normalize_frame_structure_with_files};
    use shiori_core::preview::media;
    use shiori_core::preview::{
        PreviewFileInfo, PreviewFilePixels, PreviewIdentityInput, PreviewInput, SelectedFrame,
        frame_fingerprint, plan_preview, preview_identity,
    };

    let spec = |rotated: Option<bool>| FrameStructureSpec {
        mode: FrameStructureMode::Explicit,
        grid: None,
        empty_keys: None,
        frames: Some(vec![FrameSpec {
            key: "f00".to_string(),
            source_file: Some(FileRole::Primary),
            source_file_ordinal: None,
            rect: Some(Rect {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
            }),
            rotated,
            trim: None,
            source_size: None,
            pivot: None,
            empty: None,
        }]),
        sequences: Some(vec![sequence_spec(
            "default",
            &["f00"],
            Some(12.0),
            None,
            false,
        )]),
    };
    let files_info = [SourceFileInfo {
        role: FileRole::Primary,
        ordinal: 0,
        width: 16,
        height: 16,
    }];
    let omitted = normalize_frame_structure_with_files(&spec(None), &files_info).expect("omitted");
    let explicit_false =
        normalize_frame_structure_with_files(&spec(Some(false)), &files_info).expect("false");
    assert_eq!(omitted.frame_map.frames[0].rotated, None);
    assert_eq!(explicit_false.frame_map.frames[0].rotated, None);
    assert_eq!(
        serde_json::to_value(&omitted.frame_map).unwrap(),
        serde_json::to_value(&explicit_false.frame_map).unwrap()
    );

    let rgba = pattern_rgba(16, 16, 5);
    let png = encode_png(16, 16, &rgba);
    let pixels = media::decode_png_bytes(&png).expect("decode");
    let file_info = PreviewFileInfo {
        role: FileRole::Primary,
        ordinal: 0,
        blob_sha256: shiori_core::process::auth::sha256_hex(&png),
        width: 16,
        height: 16,
    };
    let files = [PreviewFilePixels {
        info: file_info.clone(),
        pixels: pixels.into(),
    }];
    let processor =
        shiori_core::preview::processor::selected_processor(PreviewKind::Frame).expect("proc");
    let make_selected = |rotated: Option<bool>| SelectedFrame {
        frame_key: "f00".to_string(),
        empty: false,
        source_file: FileRole::Primary,
        source_file_ordinal: 0,
        source_rect: Rect {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        },
        rotated,
        trim: None,
        source_size: None,
        pivot: None,
        time_ms: None,
    };
    let selected_omitted = make_selected(None);
    let selected_false = make_selected(Some(false));
    assert_eq!(
        frame_fingerprint(&file_info.blob_sha256, "version-1", &selected_omitted, None),
        frame_fingerprint(&file_info.blob_sha256, "version-1", &selected_false, None)
    );

    let identity = |frame: &SelectedFrame| {
        preview_identity(&PreviewIdentityInput {
            asset_id: "asset-1",
            version_id: "version-1",
            kind: PreviewKind::Frame,
            background: PreviewBackground::Light,
            sequence: None,
            frames: std::slice::from_ref(frame),
            columns: 1,
            processor: &processor,
            draft: None,
            files: std::slice::from_ref(&file_info),
        })
        .expect("identity")
    };
    let id_omitted = identity(&selected_omitted);
    let id_false = identity(&selected_false);
    assert_eq!(id_omitted.preview_id, id_false.preview_id);
    assert_eq!(id_omitted.width, id_false.width);
    assert_eq!(id_omitted.height, id_false.height);

    let plan = |frame: SelectedFrame| {
        plan_preview(&PreviewInput {
            asset_id: "asset-1".to_string(),
            version_id: "version-1".to_string(),
            kind: PreviewKind::Frame,
            background: PreviewBackground::Light,
            sequence: None,
            manifest_sequence: None,
            frames: vec![frame],
            columns: 1,
            processor: processor.clone(),
            draft: None,
            files: &files,
        })
        .expect("plan")
    };
    let plan_omitted = plan(selected_omitted);
    let plan_false = plan(selected_false);
    assert_eq!(plan_omitted.manifest, plan_false.manifest);
    let manifest_json = serde_json::to_value(&plan_omitted.manifest).unwrap();
    assert!(manifest_json["frames"][0].get("rotated").is_none());
}

#[test]
fn validation_error_branches_include_exact_reasons_and_details() {
    let workspace = make_workspace();
    let rgba = pattern_rgba(32, 32, 9);
    write_png(&workspace.root, "valid.png", 32, 32, &rgba);
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.root);

    let valid_rect = Rect {
        x: 0,
        y: 0,
        width: 8,
        height: 8,
    };
    let valid_seq = || {
        Some(vec![sequence_spec(
            "default",
            &["f00"],
            Some(5.0),
            None,
            false,
        )])
    };
    let mut items: Vec<ImportManifestItem> = Vec::new();

    // 0: empty_frame_key
    let mut empty_key = frame_spec("   ", Some(valid_rect));
    empty_key.key = "   ".to_string();
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![empty_key]),
            valid_seq(),
        ),
    ));
    // 1: missing_frame_rect
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![frame_spec("f00", None)]),
            valid_seq(),
        ),
    ));
    // 2: invalid_frame_rect
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![frame_spec(
                "f00",
                Some(Rect {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 8,
                }),
            )]),
            valid_seq(),
        ),
    ));
    // 3: invalid_source_size
    let mut bad_source_size = frame_spec("f00", Some(valid_rect));
    bad_source_size.source_size = Some(Size {
        width: 0,
        height: 8,
    });
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![bad_source_size]),
            valid_seq(),
        ),
    ));
    // 4: invalid_trim
    let mut bad_trim = frame_spec("f00", Some(valid_rect));
    bad_trim.trim = Some(Rect {
        x: 0,
        y: 0,
        width: 0,
        height: 8,
    });
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![bad_trim]),
            valid_seq(),
        ),
    ));
    // 5: trim_size_mismatch
    let mut trim_mismatch = frame_spec("f00", Some(valid_rect));
    trim_mismatch.trim = Some(Rect {
        x: 0,
        y: 0,
        width: 4,
        height: 4,
    });
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![trim_mismatch]),
            valid_seq(),
        ),
    ));
    // 6: trim_out_of_bounds
    let mut trim_bounds = frame_spec("f00", Some(valid_rect));
    trim_bounds.trim = Some(Rect {
        x: 4,
        y: 4,
        width: 8,
        height: 8,
    });
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![trim_bounds]),
            valid_seq(),
        ),
    ));
    // 7: source_size_too_small
    let mut small_source = frame_spec(
        "f00",
        Some(Rect {
            x: 0,
            y: 0,
            width: 8,
            height: 12,
        }),
    );
    small_source.source_size = Some(Size {
        width: 8,
        height: 8,
    });
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![small_source]),
            valid_seq(),
        ),
    ));
    // 8: pivot_out_of_bounds
    let mut pivot_bounds = frame_spec("f00", Some(valid_rect));
    pivot_bounds.pivot = Some(Point { x: 9, y: 0 });
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![pivot_bounds]),
            valid_seq(),
        ),
    ));
    // 9: empty_frames
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(FrameStructureMode::Explicit, Some(vec![]), valid_seq()),
    ));
    // 10: missing sequences (missing_field)
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![frame_spec("f00", Some(valid_rect))]),
            None,
        ),
    ));
    // 11: empty_sequences
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![frame_spec("f00", Some(valid_rect))]),
            Some(vec![]),
        ),
    ));
    // 12: not_allowed_in_explicit (grid)
    let mut with_grid = frame_structure(
        FrameStructureMode::Explicit,
        Some(vec![frame_spec("f00", Some(valid_rect))]),
        valid_seq(),
    );
    with_grid.grid = Some(samples::grid_spec());
    items.push(manifest_item("valid.png", None, with_grid));
    // 13: not_allowed_in_explicit (empty_keys)
    let mut with_empty_keys = frame_structure(
        FrameStructureMode::Explicit,
        Some(vec![frame_spec("f00", Some(valid_rect))]),
        valid_seq(),
    );
    with_empty_keys.empty_keys = Some(vec!["f00".to_string()]);
    items.push(manifest_item("valid.png", None, with_empty_keys));
    // 14: not_allowed_in_files (grid)
    let mut files_grid = frame_structure(
        FrameStructureMode::Files,
        Some(vec![frame_spec("f00", None)]),
        valid_seq(),
    );
    files_grid.grid = Some(samples::grid_spec());
    items.push(manifest_item("valid.png", None, files_grid));
    // 15: not_allowed_in_files (empty_keys)
    let mut files_empty_keys = frame_structure(
        FrameStructureMode::Files,
        Some(vec![frame_spec("f00", None)]),
        valid_seq(),
    );
    files_empty_keys.empty_keys = Some(vec!["f00".to_string()]);
    items.push(manifest_item("valid.png", None, files_empty_keys));
    // 16: duplicate_frame_key
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![
                frame_spec("dup", Some(valid_rect)),
                frame_spec("dup", Some(valid_rect)),
            ]),
            Some(vec![sequence_spec(
                "default",
                &["dup"],
                Some(5.0),
                None,
                false,
            )]),
        ),
    ));
    // 17: unknown_source_file role
    let mut unknown_role = frame_spec("f00", Some(valid_rect));
    unknown_role.source_file = Some(FileRole::Texture);
    items.push(manifest_item(
        "valid.png",
        None,
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![unknown_role]),
            valid_seq(),
        ),
    ));
    // 18: unknown_source_file ordinal
    let mut unknown_ordinal = frame_spec("f00", Some(valid_rect));
    unknown_ordinal.source_file = Some(FileRole::Attachment);
    unknown_ordinal.source_file_ordinal = Some(1);
    items.push(manifest_item(
        "valid.png",
        Some(vec![FileSpec {
            role: FileRole::Attachment,
            source: "valid.png".to_string(),
            name: Some("a0.png".to_string()),
        }]),
        frame_structure(
            FrameStructureMode::Explicit,
            Some(vec![unknown_ordinal]),
            valid_seq(),
        ),
    ));
    // 19: grid MAX_GRID_SLOTS
    let mut huge_grid = frame_structure(FrameStructureMode::Grid, None, valid_seq());
    huge_grid.grid = Some(shiori_api::GridSpec {
        columns: 1025,
        rows: 1024,
        origin: [0, 0],
        cell: [1, 1],
        gap: [0, 0],
        order: shiori_api::FrameOrder::RowMajor,
    });
    items.push(manifest_item("valid.png", None, huge_grid));
    // 20: grid overflow
    let mut overflow_grid = frame_structure(FrameStructureMode::Grid, None, valid_seq());
    overflow_grid.grid = Some(shiori_api::GridSpec {
        columns: u32::MAX,
        rows: u32::MAX,
        origin: [0, 0],
        cell: [1, 1],
        gap: [0, 0],
        order: shiori_api::FrameOrder::RowMajor,
    });
    items.push(manifest_item("valid.png", None, overflow_grid));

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
        .expect("validation plan");
    assert_eq!(plan.failure_count, 21, "{:?}", plan.items);
    let error = |index: usize| plan.items[index].error.as_ref().unwrap();

    let e = error(0);
    assert_eq!(e.code, ErrorCode::InvalidRequest);
    assert_eq!(e.details["reason"], json!("empty_frame_key"));
    assert_eq!(e.details["field"], json!("key"));
    assert_eq!(e.details["slot_index"], json!(0));
    assert_eq!(e.details["source_file_ordinal"], json!(0));

    let e = error(1);
    assert_eq!(e.details["reason"], json!("missing_frame_rect"));
    assert_eq!(e.details["field"], json!("rect"));
    assert_eq!(e.details["slot_index"], json!(0));
    assert_eq!(e.details["frame_key"], json!("f00"));
    assert_eq!(e.details["source_file_ordinal"], json!(0));

    let e = error(2);
    assert_eq!(e.details["reason"], json!("invalid_frame_rect"));
    assert_eq!(e.details["field"], json!("rect"));
    assert_eq!(e.details["slot_index"], json!(0));
    assert_eq!(e.details["frame_key"], json!("f00"));
    assert_eq!(e.details["source_file_ordinal"], json!(0));
    assert_eq!(
        e.details["rect"],
        json!({"x": 0, "y": 0, "width": 0, "height": 8})
    );

    let e = error(3);
    assert_eq!(e.details["reason"], json!("invalid_source_size"));
    assert_eq!(e.details["field"], json!("source_size"));
    assert_eq!(e.details["slot_index"], json!(0));
    assert_eq!(e.details["frame_key"], json!("f00"));
    assert_eq!(e.details["source_file_ordinal"], json!(0));
    assert_eq!(e.details["source_size"], json!({"width": 0, "height": 8}));

    let e = error(4);
    assert_eq!(e.details["reason"], json!("invalid_trim"));
    assert_eq!(e.details["field"], json!("trim"));
    assert_eq!(e.details["slot_index"], json!(0));
    assert_eq!(e.details["frame_key"], json!("f00"));
    assert_eq!(e.details["source_file_ordinal"], json!(0));
    assert_eq!(
        e.details["trim"],
        json!({"x": 0, "y": 0, "width": 0, "height": 8})
    );

    let e = error(5);
    assert_eq!(e.details["reason"], json!("trim_size_mismatch"));
    assert_eq!(e.details["field"], json!("trim"));
    assert_eq!(e.details["slot_index"], json!(0));
    assert_eq!(e.details["frame_key"], json!("f00"));
    assert_eq!(
        e.details["trim"],
        json!({"x": 0, "y": 0, "width": 4, "height": 4})
    );
    assert_eq!(e.details["content_width"], json!(8));
    assert_eq!(e.details["content_height"], json!(8));

    let e = error(6);
    assert_eq!(e.details["reason"], json!("trim_out_of_bounds"));
    assert_eq!(e.details["field"], json!("trim"));
    assert_eq!(
        e.details["trim"],
        json!({"x": 4, "y": 4, "width": 8, "height": 8})
    );
    assert_eq!(e.details["untrimmed_width"], json!(8));
    assert_eq!(e.details["untrimmed_height"], json!(8));

    let e = error(7);
    assert_eq!(e.details["reason"], json!("source_size_too_small"));
    assert_eq!(e.details["field"], json!("source_size"));
    assert_eq!(e.details["source_size"], json!({"width": 8, "height": 8}));
    assert_eq!(e.details["content_width"], json!(8));
    assert_eq!(e.details["content_height"], json!(12));

    let e = error(8);
    assert_eq!(e.details["reason"], json!("pivot_out_of_bounds"));
    assert_eq!(e.details["field"], json!("pivot"));
    assert_eq!(e.details["pivot"], json!({"x": 9, "y": 0}));
    assert_eq!(e.details["untrimmed_width"], json!(8));
    assert_eq!(e.details["untrimmed_height"], json!(8));

    let e = error(9);
    assert_eq!(e.details["reason"], json!("empty_frames"));
    assert_eq!(e.details["field"], json!("frames"));

    let e = error(10);
    assert_eq!(e.details["reason"], json!("missing_field"));
    assert_eq!(e.details["field"], json!("sequences"));

    let e = error(11);
    assert_eq!(e.details["reason"], json!("empty_sequences"));
    assert_eq!(e.details["field"], json!("sequences"));

    let e = error(12);
    assert_eq!(e.details["reason"], json!("not_allowed_in_explicit"));
    assert_eq!(e.details["field"], json!("grid"));

    let e = error(13);
    assert_eq!(e.details["reason"], json!("not_allowed_in_explicit"));
    assert_eq!(e.details["field"], json!("empty_keys"));

    let e = error(14);
    assert_eq!(e.details["reason"], json!("not_allowed_in_files"));
    assert_eq!(e.details["field"], json!("grid"));

    let e = error(15);
    assert_eq!(e.details["reason"], json!("not_allowed_in_files"));
    assert_eq!(e.details["field"], json!("empty_keys"));

    let e = error(16);
    assert_eq!(e.details["reason"], json!("duplicate_frame_key"));
    assert_eq!(e.details["field"], json!("key"));
    assert_eq!(e.details["slot_index"], json!(1));
    assert_eq!(e.details["frame_key"], json!("dup"));

    let e = error(17);
    assert_eq!(e.details["reason"], json!("unknown_source_file"));
    assert_eq!(e.details["field"], json!("source_file"));
    assert_eq!(e.details["slot_index"], json!(0));
    assert_eq!(e.details["frame_key"], json!("f00"));
    assert_eq!(e.details["source_file"], json!("texture"));
    assert_eq!(e.details["source_file_ordinal"], json!(0));

    let e = error(18);
    assert_eq!(e.details["reason"], json!("unknown_source_file"));
    assert_eq!(e.details["source_file"], json!("attachment"));
    assert_eq!(e.details["source_file_ordinal"], json!(1));
    assert_eq!(e.details["slot_index"], json!(0));
    assert_eq!(e.details["frame_key"], json!("f00"));

    let e = error(19);
    assert_eq!(e.details["reason"], json!("out_of_range"));
    assert_eq!(e.details["field"], json!("grid"));

    let e = error(20);
    assert_eq!(e.details["reason"], json!("out_of_range"));
    assert_eq!(e.details["field"], json!("grid"));

    proc.stop();
}

#[test]
fn multifile_repeated_role_ordinals_content_preview_and_replace() {
    let workspace = make_workspace();
    let rgba_files: Vec<Vec<u8>> = (0..8u32)
        .map(|index| {
            let mut rgba = pattern_rgba(8, 8, 100 + index);
            if index > 0 {
                // One transparent pixel distinguishes per-file facts.
                rgba[3] = 0;
            }
            rgba
        })
        .collect();
    let png_files: Vec<Vec<u8>> = rgba_files
        .iter()
        .map(|rgba| encode_png(8, 8, rgba))
        .collect();
    for (index, bytes) in png_files.iter().enumerate() {
        let relative = format!("multi/{index}.png");
        let path = workspace.root.join(&relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.root);

    let mut frames = Vec::new();
    for index in 0..8u32 {
        let mut frame = frame_spec(
            &format!("f{index:02}"),
            Some(Rect {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
            }),
        );
        if index == 0 {
            frame.source_file = Some(FileRole::Primary);
        } else {
            frame.source_file = Some(FileRole::Attachment);
            let ordinal = index - 1;
            if ordinal > 0 {
                frame.source_file_ordinal = Some(ordinal);
            }
        }
        frames.push(frame);
    }
    let files_specs: Vec<FileSpec> = (1..8u32)
        .map(|index| FileSpec {
            role: FileRole::Attachment,
            source: format!("multi/{index}.png"),
            name: Some(format!("frame{index}.png")),
        })
        .collect();
    let sequence = sequence_spec(
        "default",
        &["f00", "f01", "f02", "f03", "f04", "f05", "f06", "f07"],
        Some(10.0),
        None,
        false,
    );
    let item = manifest_item(
        "multi/0.png",
        Some(files_specs),
        frame_structure(
            FrameStructureMode::Explicit,
            Some(frames),
            Some(vec![sequence]),
        ),
    );
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.clone()),
                manifest: ImportManifest { items: vec![item] },
                upload_id: None,
                preview_options: None,
            },
            None,
        )
        .expect("multi plan");
    assert_eq!(plan.success_count, 1, "{:?}", plan.items[0].error);
    let draft = plan.items[0].draft.as_ref().unwrap();
    assert_eq!(draft.file_refs.len(), 8);
    assert_eq!(draft.file_refs[0].role, FileRole::Primary);
    assert_eq!(draft.file_refs[0].ordinal, 0);
    assert_eq!(draft.file_refs[0].name, "0.png");
    for (index, file_ref) in draft.file_refs.iter().enumerate().skip(1) {
        assert_eq!(file_ref.role, FileRole::Attachment);
        assert_eq!(file_ref.ordinal, (index - 1) as u32);
        assert_eq!(file_ref.name, format!("frame{index}.png"));
        let facts = file_ref.technical_facts.as_ref().unwrap();
        assert_eq!(
            facts.sha256,
            shiori_core::process::auth::sha256_hex(&png_files[index])
        );
        assert_eq!(facts.source_width, 8);
        assert_eq!(facts.source_height, 8);
        assert_eq!(facts.transparent_pixel_count, 1);
        assert!(!facts.is_fully_opaque);
    }
    for (index, frame) in draft.frame_map.frames.iter().enumerate() {
        assert_eq!(frame.key, format!("f{index:02}"));
        if index == 0 {
            assert_eq!(frame.source_file, FileRole::Primary);
            assert_eq!(frame.source_file_ordinal, 0);
        } else {
            assert_eq!(frame.source_file, FileRole::Attachment);
            assert_eq!(frame.source_file_ordinal, (index - 1) as u32);
        }
    }
    assert_eq!(draft.frame_structure_summary.slot_count, 8);
    assert_eq!(draft.frame_structure_summary.playback_frame_count, Some(8));

    let job_id = admin
        .assets_import_commit(
            &ImportCommitParams {
                draft_id: plan.draft_id,
            },
            None,
        )
        .expect("multi commit")
        .job_id;
    let job = wait_job(&mut admin, &job_id);
    assert_eq!(job.status, JobStatus::Succeeded);
    let JobResult::ImportCommit(result) = job.result.unwrap() else {
        panic!("expected import_commit job result");
    };
    let asset_id = result.items[0].asset_id.clone().unwrap();
    let version_id = result.items[0].version_id.clone().unwrap();
    let asset = get_asset(&mut admin, &asset_id);
    assert_eq!(asset.version.file_refs.len(), 8);
    assert_eq!(asset.version.file_refs[0].role, FileRole::Primary);
    assert_eq!(asset.version.file_refs[0].ordinal, 0);
    for (index, file_ref) in asset.version.file_refs.iter().enumerate().skip(1) {
        assert_eq!(file_ref.role, FileRole::Attachment);
        assert_eq!(file_ref.ordinal, (index - 1) as u32);
        assert_eq!(
            file_ref.technical_facts.as_ref().unwrap().sha256,
            shiori_core::process::auth::sha256_hex(&png_files[index])
        );
    }

    // content.read resolves each (role, ordinal) pair.
    for (index, file_png) in png_files.iter().enumerate() {
        let (role, ordinal) = if index == 0 {
            (FileRole::Primary, 0)
        } else {
            (FileRole::Attachment, (index - 1) as u32)
        };
        let content = admin
            .content_read(&ContentReadParams {
                asset_id: asset_id.clone(),
                version_id: Some(version_id.clone()),
                file_role: Some(role),
                ordinal: Some(ordinal),
                offset: None,
                max_bytes: None,
            })
            .expect("content.read ordinal");
        assert_eq!(content.file_role, role);
        assert_eq!(content.ordinal, ordinal);
        assert_eq!(
            content.name,
            if index == 0 {
                "0.png".to_string()
            } else {
                format!("frame{index}.png")
            }
        );
        assert_eq!(
            content.sha256,
            shiori_core::process::auth::sha256_hex(file_png)
        );
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(&content.data_base64)
                .unwrap(),
            *file_png
        );
    }
    for (role, ordinal) in [(FileRole::Attachment, 7u32), (FileRole::Primary, 1u32)] {
        let error = expect_api_error(admin.content_read(&ContentReadParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            file_role: Some(role),
            ordinal: Some(ordinal),
            offset: None,
            max_bytes: None,
        }));
        assert_eq!(error.code, ErrorCode::NotFound);
        assert!(error.details.is_empty());
    }

    let preview = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("multi filmstrip");
    assert_eq!(preview.frames.len(), 8);
    for (index, frame) in preview.frames.iter().enumerate() {
        assert_eq!(frame.frame_key, format!("f{index:02}"));
        assert_eq!(frame.time_ms, Some(index as f64 * 100.0));
        if index == 0 {
            assert_eq!(frame.source_file, Some(FileRole::Primary));
            assert_eq!(frame.source_file_ordinal, 0);
        } else {
            assert_eq!(frame.source_file, Some(FileRole::Attachment));
            assert_eq!(frame.source_file_ordinal, (index - 1) as u32);
        }
        assert_eq!(
            frame.pixel_sha256,
            shiori_core::process::auth::sha256_hex(&rgba_files[index])
        );
    }
    let blob_sha_ordinal1 = shiori_core::process::auth::sha256_hex(&png_files[2]);
    let expected_fp_text = format!(
        "shiori-frame-fingerprint-v1\n{blob_sha_ordinal1}\n{version_id}\nf02\nx=0;y=0;width=8;height=8\ndefault\nf00,f01,f02,f03,f04,f05,f06,f07\n10.000\nfalse\nsource_file_ordinal=1"
    );
    assert_eq!(
        preview.frames[2].fingerprint,
        format!(
            "fp1_{}",
            shiori_core::process::auth::sha256_hex(expected_fp_text.as_bytes())
        )
    );
    let expected_fp_ordinal0 = format!(
        "shiori-frame-fingerprint-v1\n{}\n{version_id}\nf01\nx=0;y=0;width=8;height=8\ndefault\nf00,f01,f02,f03,f04,f05,f06,f07\n10.000\nfalse",
        shiori_core::process::auth::sha256_hex(&png_files[1])
    );
    assert_eq!(
        preview.frames[1].fingerprint,
        format!(
            "fp1_{}",
            shiori_core::process::auth::sha256_hex(expected_fp_ordinal0.as_bytes())
        )
    );
    let preview_again = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("multi filmstrip again");
    assert_eq!(preview_again.preview_id, preview.preview_id);
    assert_eq!(preview_again.frames, preview.frames);
    let preview_read = admin
        .previews_read(&PreviewReadParams {
            preview_id: preview.preview_id.clone(),
            max_size: None,
        })
        .expect("read multi filmstrip");
    let png = base64::engine::general_purpose::STANDARD
        .decode(&preview_read.data_base64)
        .unwrap();
    let (png_width, _png_height, png_rgba) = decode_png_rgba(&png);
    for (index, frame) in preview.frames.iter().enumerate() {
        let expected = pixel_at(&rgba_files[index], 8, 1, 1);
        assert_eq!(
            pixel_at(
                &png_rgba,
                png_width,
                frame.preview_rect.x + 1,
                frame.preview_rect.y + 1
            ),
            expected,
            "filmstrip cell {index}"
        );
    }

    // replace_content multi-file with repeated attachment roles/ordinals.
    let rep_rgba: Vec<Vec<u8>> = (0..4u32)
        .map(|index| pattern_rgba(8, 8, 200 + index))
        .collect();
    let rep_png: Vec<Vec<u8>> = rep_rgba.iter().map(|rgba| encode_png(8, 8, rgba)).collect();
    for (index, bytes) in rep_png.iter().enumerate() {
        let path = workspace.root.join(format!("rep/{index}.png"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let mut rep_frames = Vec::new();
    for (index, key) in ["r0", "r1", "r2", "r3"].iter().enumerate() {
        let mut frame = frame_spec(
            key,
            Some(Rect {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
            }),
        );
        if index == 0 {
            frame.source_file = Some(FileRole::Primary);
        } else {
            frame.source_file = Some(FileRole::Attachment);
            if index > 1 {
                frame.source_file_ordinal = Some((index - 1) as u32);
            }
        }
        rep_frames.push(frame);
    }
    let rep_files = vec![
        FileSpec {
            role: FileRole::Attachment,
            source: "rep/1.png".to_string(),
            name: Some("r1.png".to_string()),
        },
        FileSpec {
            role: FileRole::Attachment,
            source: "rep/2.png".to_string(),
            name: Some("r2.png".to_string()),
        },
        FileSpec {
            role: FileRole::Attachment,
            source: "rep/3.png".to_string(),
            name: Some("r3.png".to_string()),
        },
    ];
    let replace_structure = frame_structure(
        FrameStructureMode::Explicit,
        Some(rep_frames),
        Some(vec![sequence_spec(
            "default",
            &["r0", "r1", "r2", "r3"],
            Some(20.0),
            None,
            false,
        )]),
    );
    let mut replace_params = ReplaceContentParams {
        asset_id: asset_id.clone(),
        expected_version: version_id.clone(),
        root_id: Some(root_id.clone()),
        source: "rep/0.png".to_string(),
        files: Some(rep_files),
        frame_structure: Some(replace_structure),
        dry_run: Some(true),
        upload_id: None,
        reuse_frame_structure: None,
    };
    let dry = admin
        .assets_replace_content(&replace_params, None)
        .expect("replace dry");
    let plan_version = dry.plan.as_ref().expect("plan");
    assert_eq!(plan_version.file_refs.len(), 4);
    assert_eq!(plan_version.file_refs[0].role, FileRole::Primary);
    assert_eq!(plan_version.file_refs[0].ordinal, 0);
    for (offset, file_ref) in plan_version.file_refs.iter().skip(1).enumerate() {
        assert_eq!(file_ref.role, FileRole::Attachment);
        assert_eq!(file_ref.ordinal, offset as u32);
    }
    assert_eq!(
        plan_version
            .frame_map
            .frames
            .iter()
            .map(|frame| frame.source_file_ordinal)
            .collect::<Vec<_>>(),
        vec![0, 0, 1, 2]
    );
    replace_params.dry_run = Some(false);
    let applied = admin
        .assets_replace_content(&replace_params, Some("multi-replace"))
        .expect("replace apply");
    assert_eq!(applied.previous_version_id, version_id);
    let new_version_id = applied.new_version_id.clone().unwrap();
    let new_version = applied.version.as_ref().expect("new version");
    assert_eq!(new_version.file_refs.len(), 4);
    for (offset, file_ref) in new_version.file_refs.iter().skip(1).enumerate() {
        assert_eq!(file_ref.role, FileRole::Attachment);
        assert_eq!(file_ref.ordinal, offset as u32);
    }
    let content = admin
        .content_read(&ContentReadParams {
            asset_id: asset_id.clone(),
            version_id: Some(new_version_id.clone()),
            file_role: Some(FileRole::Attachment),
            ordinal: Some(2),
            offset: None,
            max_bytes: None,
        })
        .expect("read replaced ordinal 2");
    assert_eq!(content.ordinal, 2);
    assert_eq!(content.name, "r3.png");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(&content.data_base64)
            .unwrap(),
        rep_png[3]
    );
    let new_preview = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: Some(new_version_id.clone()),
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("new multi filmstrip");
    assert_eq!(new_preview.frames.len(), 4);
    for (index, frame) in new_preview.frames.iter().enumerate() {
        assert_eq!(
            frame.pixel_sha256,
            shiori_core::process::auth::sha256_hex(&rep_rgba[index])
        );
    }
    // Old version remains fully readable.
    let old_content = admin
        .content_read(&ContentReadParams {
            asset_id,
            version_id: Some(version_id),
            file_role: Some(FileRole::Attachment),
            ordinal: Some(6),
            offset: None,
            max_bytes: None,
        })
        .expect("old version ordinal 6");
    assert_eq!(
        old_content.sha256,
        shiori_core::process::auth::sha256_hex(&png_files[7])
    );

    proc.stop();
}

#[test]
fn same_frame_map_sequences_reverse_and_interleaved_are_independent() {
    let workspace = make_workspace();
    samples::write_sample_tree(&workspace.root).expect("write samples");
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.root);
    let spec = FrameStructureSpec {
        mode: FrameStructureMode::Grid,
        grid: Some(samples::grid_spec()),
        empty_keys: Some(vec![samples::ATLAS_EMPTY_KEY.to_string()]),
        frames: None,
        sequences: Some(vec![
            SequenceSpec {
                name: "default".to_string(),
                frames: vec![
                    "f04".to_string(),
                    "f00".to_string(),
                    "f05".to_string(),
                    "f01".to_string(),
                ],
                fps: Some(10.0),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            },
            SequenceSpec {
                name: "reverse".to_string(),
                frames: vec![
                    "f06".to_string(),
                    "f05".to_string(),
                    "f04".to_string(),
                    "f03".to_string(),
                    "f02".to_string(),
                    "f01".to_string(),
                    "f00".to_string(),
                ],
                fps: None,
                frame_durations_ms: Some(vec![100, 150, 200, 250, 300, 350, 400]),
                loop_play: true,
                pivot: None,
            },
        ]),
    };
    let item = ImportManifestItem {
        source: "a/upward_burst.png".to_string(),
        files: None,
        metadata: Some(MetadataFields {
            title: Some("序列方向测试".to_string()),
            ..MetadataFields::default()
        }),
        frame_structure: Some(spec),
        placement: None,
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
        .expect("sequence plan");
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
    assert_eq!(asset.version.sequences.len(), 2);
    assert_eq!(asset.version.default_sequence.as_deref(), Some("default"));
    assert_eq!(asset.version.frame_map.frames.len(), 8);

    let atlas = samples::source_rgba(samples::SampleCode::A);
    let frame_rect = |key: &str| -> Rect {
        let index: u32 = key[1..].parse().expect("frame index");
        Rect {
            x: (index % 4) * 64,
            y: (index / 4) * 64,
            width: 64,
            height: 64,
        }
    };
    let frame_pixels = |key: &str| -> String { raw_crop_sha256(&atlas, 256, frame_rect(key)) };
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
            version_id: Some(version_id.clone()),
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("default interleaved filmstrip");
    assert_eq!(default_filmstrip.sequence.as_deref(), Some("default"));
    let default_order = ["f04", "f00", "f05", "f01"];
    assert_eq!(default_filmstrip.frames.len(), default_order.len());
    for (position, frame) in default_filmstrip.frames.iter().enumerate() {
        let key = default_order[position];
        assert_eq!(frame.index, position as u32);
        assert_eq!(frame.label, position as u32 + 1);
        assert_eq!(frame.frame_key, key);
        assert_eq!(frame.source_rect, frame_rect(key));
        assert_eq!(frame.time_ms, Some(position as f64 * 100.0));
        assert_eq!(frame.pixel_sha256, frame_pixels(key));
        assert_eq!(
            frame.fingerprint,
            expected_fingerprint(key, "default", "f04,f00,f05,f01", "10.000", "false"),
            "fingerprint for default/{key}"
        );
    }
    assert!(
        default_filmstrip
            .frames
            .iter()
            .all(|frame| !frame.empty && frame.source_file == Some(FileRole::Primary))
    );
    let default_explicit_param = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            kind: PreviewKind::Filmstrip,
            sequence: Some("default".to_string()),
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("explicit default sequence filmstrip");
    assert_eq!(
        default_explicit_param.preview_id, default_filmstrip.preview_id,
        "cache key must be identical for omitted and explicit default sequence"
    );
    assert_eq!(default_explicit_param.frames, default_filmstrip.frames);

    let reverse_filmstrip = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            kind: PreviewKind::Filmstrip,
            sequence: Some("reverse".to_string()),
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("reverse filmstrip");
    assert_eq!(reverse_filmstrip.sequence.as_deref(), Some("reverse"));
    assert_ne!(
        reverse_filmstrip.preview_id, default_filmstrip.preview_id,
        "sequence definition must be part of the cache key"
    );
    let reverse_order = ["f06", "f05", "f04", "f03", "f02", "f01", "f00"];
    let reverse_times = [0.0, 100.0, 250.0, 450.0, 700.0, 1000.0, 1350.0];
    assert_eq!(reverse_filmstrip.frames.len(), reverse_order.len());
    for (position, frame) in reverse_filmstrip.frames.iter().enumerate() {
        let key = reverse_order[position];
        assert_eq!(frame.index, position as u32);
        assert_eq!(frame.label, position as u32 + 1);
        assert_eq!(frame.frame_key, key);
        assert_eq!(frame.time_ms, Some(reverse_times[position]));
        assert_eq!(frame.pixel_sha256, frame_pixels(key));
        assert_eq!(
            frame.fingerprint,
            expected_fingerprint(
                key,
                "reverse",
                "f06,f05,f04,f03,f02,f01,f00",
                "ms=100,150,200,250,300,350,400",
                "true"
            ),
            "fingerprint for reverse/{key}"
        );
    }
    // Same frame key f04 shares pixels but not sequence fingerprint across sequences.
    let default_f04 = default_filmstrip
        .frames
        .iter()
        .find(|frame| frame.frame_key == "f04")
        .expect("default f04");
    let reverse_f04 = reverse_filmstrip
        .frames
        .iter()
        .find(|frame| frame.frame_key == "f04")
        .expect("reverse f04");
    assert_eq!(default_f04.pixel_sha256, reverse_f04.pixel_sha256);
    assert_ne!(default_f04.fingerprint, reverse_f04.fingerprint);
    let reverse_again = admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: Some(version_id.clone()),
            kind: PreviewKind::Filmstrip,
            sequence: Some("reverse".to_string()),
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Dark),
            columns: None,
        })
        .expect("reverse filmstrip again");
    assert_eq!(reverse_again.preview_id, reverse_filmstrip.preview_id);
    assert_eq!(reverse_again.frames, reverse_filmstrip.frames);
    let default_read = admin
        .previews_read(&PreviewReadParams {
            preview_id: default_filmstrip.preview_id.clone(),
            max_size: None,
        })
        .expect("read default filmstrip");
    let reverse_read = admin
        .previews_read(&PreviewReadParams {
            preview_id: reverse_filmstrip.preview_id.clone(),
            max_size: None,
        })
        .expect("read reverse filmstrip");
    assert_eq!(default_read.preview.sequence.as_deref(), Some("default"));
    assert_eq!(reverse_read.preview.sequence.as_deref(), Some("reverse"));
    assert_ne!(default_read.image_sha256, reverse_read.image_sha256);

    // Frame-level search uses the selected sequence to drive playback position.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let reverse_search = admin
            .assets_search(&SearchParams {
                query: None,
                filters: SearchFilters {
                    playback_frame_count: Some(7),
                    loop_play: Some(true),
                    ..SearchFilters::default()
                },
                limit: Some(50),
                cursor: None,
                preview: Some(shiori_api::SearchPreviewRequest {
                    kind: PreviewKind::Filmstrip,
                    background: Some(PreviewBackground::Dark),
                    inline: Some(true),
                    columns: None,
                    max_size: None,
                }),
                result_level: Some(shiori_api::SearchResultLevel::Frame),
            })
            .expect("reverse frame search");
        if reverse_search.retrieval.coverage.derived_features_indexed == 1
            && reverse_search
                .items
                .iter()
                .any(|card| card.asset_id == asset_id)
        {
            assert_eq!(reverse_search.items.len(), 4, "{reverse_search:?}");
            let expected_keys = ["f06", "f04", "f02", "f00"];
            let expected_times = [0.0, 250.0, 700.0, 1350.0];
            let expected_indices = [6u32, 4, 2, 0];
            for (position, card) in reverse_search.items.iter().enumerate() {
                assert_eq!(card.asset_id, asset_id);
                assert_eq!(card.sequence.as_deref(), Some("reverse"));
                assert_eq!(card.matched_sequence.as_deref(), Some("reverse"));
                assert_eq!(
                    card.result_level,
                    Some(shiori_api::SearchResultLevel::Frame)
                );
                assert_eq!(card.frame_key.as_deref(), Some(expected_keys[position]));
                assert_eq!(
                    card.time_ms,
                    Some(expected_times[position]),
                    "playback time for {}",
                    expected_keys[position]
                );
                assert_eq!(card.frame_index, Some(expected_indices[position]));
                let preview = &card.inline_preview.as_ref().expect("inline").preview;
                assert_eq!(preview.preview_id, reverse_filmstrip.preview_id);
                let frame = &preview.frames[2 * position];
                assert_eq!(card.frame_key.as_ref(), Some(&frame.frame_key));
                assert_eq!(card.frame_label, Some(frame.label));
            }
            break;
        }
        assert!(Instant::now() < deadline, "search index did not update");
        std::thread::sleep(Duration::from_millis(30));
    }
    let default_search = admin
        .assets_search(&SearchParams {
            query: None,
            filters: SearchFilters {
                playback_frame_count: Some(4),
                fps: Some(10.0),
                loop_play: Some(false),
                ..SearchFilters::default()
            },
            limit: Some(50),
            cursor: None,
            preview: None,
            result_level: Some(shiori_api::SearchResultLevel::Frame),
        })
        .expect("default frame search");
    assert_eq!(default_search.items.len(), 2, "{default_search:?}");
    let expected_keys = ["f04", "f05"];
    let expected_times = [0.0, 200.0];
    let expected_indices = [4u32, 5];
    for (position, card) in default_search.items.iter().enumerate() {
        assert_eq!(card.asset_id, asset_id);
        assert_eq!(card.sequence.as_deref(), Some("default"));
        assert_eq!(card.matched_sequence.as_deref(), Some("default"));
        assert_eq!(card.frame_key.as_deref(), Some(expected_keys[position]));
        assert_eq!(card.time_ms, Some(expected_times[position]));
        assert_eq!(card.frame_index, Some(expected_indices[position]));
        assert_eq!(
            card.frame_label,
            Some(default_filmstrip.frames[2 * position].label)
        );
    }

    for (query, expected) in [("序列方向测试 起始", "f06"), ("序列方向测试 消散", "f00")]
    {
        let search = admin
            .assets_search(&SearchParams {
                query: Some(query.to_string()),
                filters: SearchFilters {
                    loop_play: Some(true),
                    ..SearchFilters::default()
                },
                ..SearchParams::default()
            })
            .expect("stage search");
        let card = &search.items[0];
        assert_eq!(card.matched_sequence.as_deref(), Some("reverse"));
        assert_eq!(card.matched_frame_key.as_deref(), Some(expected));
        assert!(
            card.reasons
                .iter()
                .any(|reason| reason.field == "derived.features"
                    && reason.detail.contains("motion_direction=down"))
        );
    }

    proc.stop();
}
