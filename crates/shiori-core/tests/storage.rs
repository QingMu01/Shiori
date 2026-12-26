use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::{
    AddImportRootParams, ApiClient, AssetGetRequest, AssetsGetParams, CapabilityTier, ClientError,
    ContentReadParams, ErrorCode, EventsReadParams, FrameStructureMode, FrameStructureSpec,
    GcParams, GetJobParams, ImportManifest, ImportPlanParams, ImportWarning, IssueSessionParams,
    IssueSessionResult, MetadataPatch, PreviewKind, PreviewReadParams, PreviewsGetParams,
    PrincipalKind, PrincipalRef, SessionQuota, UpdateMetadataParams,
};
use shiori_core::assets::frames;
use shiori_core::samples::{self, SampleCode};
use shiori_core::test_support::{self, SeedAssetSpec};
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
        let child = command.spawn().expect("spawn shiori-core");
        Self {
            child,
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

    fn wait_exit(&mut self, timeout: Duration) -> Option<ExitStatus> {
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
        if self.wait_exit(Duration::from_secs(5)).is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
            self.finished = true;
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

fn single_spec() -> FrameStructureSpec {
    FrameStructureSpec {
        mode: FrameStructureMode::Single,
        grid: None,
        empty_keys: None,
        sequences: None,
        frames: None,
    }
}

fn seed_sample_asset(
    library: &Path,
    samples_root: &Path,
    code: SampleCode,
    frame_structure: &FrameStructureSpec,
) -> test_support::SeedAssetResult {
    let relative = code.relative_path();
    let source_path = samples_root.join(relative);
    let filename = source_path
        .file_name()
        .and_then(|name| name.to_str())
        .expect("filename");
    let metadata = samples::sample_metadata(code);
    let spec = SeedAssetSpec {
        source_path: &source_path,
        source_name: filename,
        frame_structure,
        metadata: &metadata,
    };
    test_support::seed_imported_asset(library, &spec).expect("seed asset")
}

fn issue_params(subject: &str, tier: CapabilityTier) -> IssueSessionParams {
    IssueSessionParams {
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
    }
}

fn issue_session(admin: &mut ApiClient, subject: &str, tier: CapabilityTier) -> IssueSessionResult {
    admin
        .admin_session_issue(&issue_params(subject, tier))
        .expect("issue session")
}

fn open_db(library: &Path) -> Connection {
    Connection::open(library.join("catalog.db")).expect("open catalog")
}

fn count(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |row| row.get(0))
        .expect("count query")
}

fn audit_count(db: &Connection, command: &str) -> i64 {
    db.query_row(
        "SELECT COUNT(*) FROM audit_events WHERE command = ?1",
        [command],
        |row| row.get(0),
    )
    .expect("audit count")
}

fn blob_path(library: &Path, sha256: &str) -> PathBuf {
    library
        .join("blobs")
        .join(&sha256[..2])
        .join(&sha256[2..4])
        .join(sha256)
}

fn derived_files(library: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let dir = library.join("derived");
    collect_files(&dir, &mut files);
    files
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, out);
        } else if path.is_file() {
            out.push(path);
        }
    }
}

fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    loop {
        if predicate() {
            return;
        }
        if Instant::now() >= deadline {
            panic!("condition was not met in {timeout:?}");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

// ---------------------------------------------------------------------------
// Frame structure normalization (reusable module)
// ---------------------------------------------------------------------------

#[test]
fn frame_structure_normalizes_grids_keys_warnings_and_errors() {
    let spec_a = samples::sample_frame_structure(SampleCode::A);
    let normalized = frames::normalize_frame_structure(&spec_a, 256, 128).expect("normalize A");
    assert_eq!(normalized.frame_map.mode, FrameStructureMode::Grid);
    assert_eq!(normalized.frame_map.frames.len(), 8);
    let keys: Vec<&str> = normalized
        .frame_map
        .frames
        .iter()
        .map(|frame| frame.key.as_str())
        .collect();
    assert_eq!(
        keys,
        vec!["f00", "f01", "f02", "f03", "f04", "f05", "f06", "f07"]
    );
    let f04 = normalized
        .frame_map
        .frames
        .iter()
        .find(|frame| frame.key == "f04")
        .unwrap();
    assert_eq!(
        (f04.rect.x, f04.rect.y, f04.rect.width, f04.rect.height),
        (0, 64, 64, 64)
    );
    let f07 = normalized
        .frame_map
        .frames
        .iter()
        .find(|frame| frame.key == "f07")
        .unwrap();
    assert_eq!((f07.rect.x, f07.rect.y), (192, 64));
    assert!(f07.empty);
    assert_eq!(normalized.default_sequence.as_deref(), Some("default"));
    assert_eq!(normalized.summary.slot_count, 8);
    assert_eq!(normalized.summary.empty_slot_count, 1);
    assert_eq!(normalized.summary.cell_width, Some(64));
    assert_eq!(normalized.summary.cell_height, Some(64));
    assert_eq!(normalized.summary.playback_frame_count, Some(7));
    assert_eq!(normalized.summary.fps, Some(12.0));
    assert_eq!(normalized.summary.loop_play, Some(false));
    assert_eq!(normalized.warnings.len(), 1);
    assert_eq!(normalized.warnings[0].code, "empty_slot_not_in_sequence");
    assert_eq!(normalized.warnings[0].details["frame_key"], json!("f07"));

    // B plays the empty slot and produces the corresponding warning instead.
    let spec_b = samples::sample_frame_structure(SampleCode::B);
    let normalized_b = frames::normalize_frame_structure(&spec_b, 256, 128).expect("normalize B");
    assert_eq!(normalized_b.summary.playback_frame_count, Some(8));
    assert!(
        normalized_b
            .warnings
            .iter()
            .any(|warning| warning.code == "sequence_includes_empty_frame")
    );
    assert!(
        !normalized_b
            .warnings
            .iter()
            .any(|warning| warning.code == "empty_slot_not_in_sequence")
    );

    // Single mode defaults and forbidden extra fields.
    let single = frames::normalize_frame_structure(&single_spec(), 64, 64).expect("single");
    assert_eq!(single.asset_class, shiori_api::AssetClass::StaticImage);
    assert_eq!(single.frame_map.frames.len(), 1);
    assert_eq!(single.frame_map.frames[0].key, "f00");
    assert_eq!(single.summary.slot_count, 1);
    assert_eq!(single.summary.cell_width, Some(64));
    assert_eq!(single.summary.playback_frame_count, None);
    let single_with_grid = FrameStructureSpec {
        mode: FrameStructureMode::Single,
        grid: Some(samples::grid_spec()),
        empty_keys: None,
        sequences: None,
        frames: None,
    };
    let err = frames::normalize_frame_structure(&single_with_grid, 64, 64).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidRequest);

    // Out-of-bounds message details identify the first offending slot.
    let width_err = frames::normalize_frame_structure(&spec_a, 256, 120).unwrap_err();
    assert_eq!(width_err.code, ErrorCode::InvalidRequest);
    assert_eq!(
        width_err.details.get("reason").and_then(Value::as_str),
        Some("grid_out_of_bounds")
    );
    assert_eq!(
        width_err.details.get("slot_index").and_then(Value::as_u64),
        Some(4)
    );
    assert_eq!(
        width_err.details.get("frame_key").and_then(Value::as_str),
        Some("f04")
    );
    assert_eq!(
        width_err.details.get("rect"),
        Some(&json!({"x": 0, "y": 64, "width": 64, "height": 64}))
    );
    assert_eq!(
        width_err
            .details
            .get("source_width")
            .and_then(Value::as_u64),
        Some(256)
    );
    assert_eq!(
        width_err
            .details
            .get("source_height")
            .and_then(Value::as_u64),
        Some(120)
    );

    // Column-major ordering changes coordinates and the first offending slot.
    let mut column_spec = spec_a.clone();
    let mut grid = samples::grid_spec();
    grid.order = shiori_api::FrameOrder::ColumnMajor;
    column_spec.grid = Some(grid);
    let col = frames::normalize_frame_structure(&column_spec, 256, 128).expect("column major");
    let f01 = col
        .frame_map
        .frames
        .iter()
        .find(|frame| frame.key == "f01")
        .unwrap();
    assert_eq!((f01.rect.x, f01.rect.y), (0, 64));

    // Margin warning reports both unused margins.
    let margin_spec = FrameStructureSpec {
        mode: FrameStructureMode::Grid,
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
    };
    let margin = frames::normalize_frame_structure(&margin_spec, 100, 50).expect("margin");
    let warning = margin
        .warnings
        .iter()
        .find(|warning| warning.code == "grid_margin_unused")
        .expect("margin warning");
    assert_eq!(warning.details["right_margin"], json!(40));
    assert_eq!(warning.details["bottom_margin"], json!(20));

    // 101 slots switch to three-digit keys.
    let big_spec = FrameStructureSpec {
        mode: FrameStructureMode::Grid,
        grid: Some(shiori_api::GridSpec {
            columns: 101,
            rows: 1,
            origin: [0, 0],
            cell: [1, 1],
            gap: [0, 0],
            order: shiori_api::FrameOrder::RowMajor,
        }),
        empty_keys: None,
        frames: None,
        sequences: Some(vec![shiori_api::SequenceSpec {
            name: "default".to_string(),
            frames: vec!["f000".to_string(), "f100".to_string()],
            fps: Some(1.0),
            frame_durations_ms: None,
            loop_play: false,
            pivot: None,
        }]),
    };
    let big = frames::normalize_frame_structure(&big_spec, 101, 1).expect("101 slots");
    assert_eq!(big.frame_map.frames.first().unwrap().key, "f000");
    assert_eq!(big.frame_map.frames.last().unwrap().key, "f100");
    assert_eq!(big.summary.slot_count, 101);

    // Validation errors.
    let mut dup_empty = spec_a.clone();
    dup_empty.empty_keys = Some(vec!["f07".to_string(), "f07".to_string()]);
    let err = frames::normalize_frame_structure(&dup_empty, 256, 128).unwrap_err();
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("duplicate_empty_key")
    );
    let mut unknown_empty = spec_a.clone();
    unknown_empty.empty_keys = Some(vec!["f99".to_string()]);
    let err = frames::normalize_frame_structure(&unknown_empty, 256, 128).unwrap_err();
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("unknown_frame_key")
    );
    let mut bad_fps = spec_a.clone();
    bad_fps.sequences.as_mut().unwrap()[0].fps = Some(1000.5);
    let err = frames::normalize_frame_structure(&bad_fps, 256, 128).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidRequest);
    let mut durations = spec_a.clone();
    durations.sequences.as_mut().unwrap()[0].frame_durations_ms = Some(vec![100]);
    let err = frames::normalize_frame_structure(&durations, 256, 128).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidRequest);
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("timing_conflict")
    );
    for mode in [FrameStructureMode::Explicit, FrameStructureMode::Files] {
        let spec = FrameStructureSpec {
            mode,
            grid: None,
            empty_keys: None,
            sequences: None,
            frames: None,
        };
        let err = frames::normalize_frame_structure(&spec, 64, 64).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidRequest);
        assert_eq!(
            err.details.get("reason").and_then(Value::as_str),
            Some("missing_field")
        );
    }
}

// ---------------------------------------------------------------------------
// Content read
// ---------------------------------------------------------------------------

#[test]
fn content_read_supports_chunks_versions_roles_trash_and_bounds() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let d_bytes = fs::read(samples_root.join("d/upward_burst.png")).expect("read D");
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);

    let params = ContentReadParams {
        ordinal: None,
        asset_id: seeded.asset_id.clone(),
        version_id: None,
        file_role: None,
        offset: None,
        max_bytes: None,
    };
    let seeded_view = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(seeded_view.version.technical_facts.source_width, 64);
    assert_eq!(seeded_view.version.technical_facts.source_height, 64);
    assert!(seeded_view.version.technical_facts.has_alpha_channel);
    assert_eq!(
        seeded_view.version.technical_facts.transparent_pixel_count,
        0
    );
    assert!(seeded_view.version.technical_facts.is_fully_opaque);
    let full = admin.content_read(&params).expect("full read");
    assert_eq!(full.asset_id, seeded.asset_id);
    assert_eq!(full.version_id, seeded.version_id);
    assert_eq!(full.file_role, shiori_api::FileRole::Primary);
    assert_eq!(full.name, "upward_burst.png");
    assert_eq!(full.mime, "image/png");
    assert_eq!(full.sha256, seeded.blob_sha256);
    assert_eq!(full.total_size, d_bytes.len() as u64);
    assert_eq!(full.offset, 0);
    assert_eq!(full.bytes_returned, d_bytes.len() as u64);
    assert!(!full.truncated);
    assert_eq!(full.encoding, "base64");
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&full.data_base64)
        .expect("decode base64");
    assert_eq!(decoded, d_bytes);

    let head = admin
        .content_read(&ContentReadParams {
            ordinal: None,
            max_bytes: Some(100),
            ..params.clone()
        })
        .expect("head chunk");
    assert_eq!(head.bytes_returned, 100);
    assert!(head.truncated);
    let head_bytes = base64::engine::general_purpose::STANDARD
        .decode(&head.data_base64)
        .unwrap();
    assert_eq!(&head_bytes[..], &d_bytes[..100]);

    let rest = admin
        .content_read(&ContentReadParams {
            ordinal: None,
            offset: Some(100),
            max_bytes: Some(1024 * 1024),
            ..params.clone()
        })
        .expect("rest chunk");
    assert_eq!(rest.bytes_returned, (d_bytes.len() - 100) as u64);
    assert!(!rest.truncated);
    let rest_bytes = base64::engine::general_purpose::STANDARD
        .decode(&rest.data_base64)
        .unwrap();
    assert_eq!(&rest_bytes[..], &d_bytes[100..]);

    let at_end = admin
        .content_read(&ContentReadParams {
            ordinal: None,
            offset: Some(d_bytes.len() as u64),
            ..params.clone()
        })
        .expect("offset at end");
    assert_eq!(at_end.bytes_returned, 0);
    assert!(!at_end.truncated);
    assert_eq!(at_end.data_base64, "");

    let past_end = expect_api_error(admin.content_read(&ContentReadParams {
        ordinal: None,
        offset: Some(d_bytes.len() as u64 + 1),
        ..params.clone()
    }));
    assert_eq!(past_end.code, ErrorCode::InvalidRequest);
    assert_eq!(
        past_end.details.get("field").and_then(Value::as_str),
        Some("offset")
    );

    let zero_max = expect_api_error(admin.content_read(&ContentReadParams {
        ordinal: None,
        max_bytes: Some(0),
        ..params.clone()
    }));
    assert_eq!(zero_max.code, ErrorCode::InvalidRequest);
    assert_eq!(
        zero_max.details.get("max").and_then(Value::as_u64),
        Some(shiori_api::MAX_CONTENT_READ_BYTES)
    );
    let over_max = expect_api_error(admin.content_read(&ContentReadParams {
        ordinal: None,
        max_bytes: Some(shiori_api::MAX_CONTENT_READ_BYTES + 1),
        ..params.clone()
    }));
    assert_eq!(over_max.code, ErrorCode::InvalidRequest);

    let missing_role = expect_api_error(admin.content_read(&ContentReadParams {
        ordinal: None,
        file_role: Some(shiori_api::FileRole::Attachment),
        ..params.clone()
    }));
    assert_eq!(missing_role.code, ErrorCode::NotFound);

    // Unknown asset/version.
    let unknown_asset = expect_api_error(admin.content_read(&ContentReadParams {
        ordinal: None,
        asset_id: uuid::Uuid::new_v4().to_string(),
        ..params.clone()
    }));
    assert_eq!(unknown_asset.code, ErrorCode::NotFound);
    let unknown_version = expect_api_error(admin.content_read(&ContentReadParams {
        ordinal: None,
        version_id: Some(uuid::Uuid::new_v4().to_string()),
        ..params.clone()
    }));
    assert_eq!(unknown_version.code, ErrorCode::NotFound);

    // Version replacement keeps the old version readable by explicit ID.
    let replaced = admin
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                asset_id: seeded.asset_id.clone(),
                expected_version: seeded.version_id.clone(),
                root_id: Some(root_id.clone()),
                source: "a/upward_burst.png".to_string(),
                frame_structure: None,
                dry_run: None,
                files: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace D with A");
    let new_version = replaced.new_version_id.expect("new version");
    assert_eq!(replaced.current_version_id, new_version);
    let old_read = admin
        .content_read(&ContentReadParams {
            ordinal: None,
            version_id: Some(seeded.version_id.clone()),
            ..params.clone()
        })
        .expect("old version read");
    assert_eq!(old_read.sha256, seeded.blob_sha256);
    let new_read = admin.content_read(&params).expect("new current read");
    assert_eq!(new_read.version_id, new_version);
    assert_eq!(
        new_read.sha256,
        "04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d"
    );

    // Trashed assets stay readable by explicit request.
    admin
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash");
    let trashed_read = admin.content_read(&params).expect("trashed read");
    assert_eq!(trashed_read.bytes_returned, new_read.total_size);

    // Purge makes content unreadable.
    {
        let db = open_db(&library);
        db.execute(
            "UPDATE assets SET lifecycle = 'purged' WHERE asset_id = ?1",
            [&seeded.asset_id],
        )
        .unwrap();
    }
    let purged = expect_api_error(admin.content_read(&params));
    assert_eq!(purged.code, ErrorCode::NotFound);
    assert!(purged.details.is_empty());

    proc.stop();
}

// ---------------------------------------------------------------------------
// Metadata
// ---------------------------------------------------------------------------

#[test]
fn metadata_updates_batches_history_permissions_and_validation() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let second = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let ro = issue_session(&mut admin, "meta-ro", CapabilityTier::ReadOnly);
    let mw = issue_session(&mut admin, "meta-mw", CapabilityTier::MetadataWrite);
    let fw = issue_session(&mut admin, "meta-fw", CapabilityTier::FullContentWrite);
    let mut ro_client = ApiClient::connect_data(&runtime, &ro.token).unwrap();
    let mut mw_client = ApiClient::connect_data(&runtime, &mw.token).unwrap();
    let mut fw_client = ApiClient::connect_data(&runtime, &fw.token).unwrap();

    let initial = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("initial get")
        .items[0]
        .asset
        .clone()
        .expect("asset view");
    assert_eq!(initial.metadata_revision, 1);
    assert_eq!(initial.metadata.revision, 1);
    assert_eq!(initial.metadata.history.len(), 1);
    assert_eq!(initial.metadata.history[0].revision, 1);
    assert_eq!(
        initial.metadata.field_sources.get("title").unwrap().kind,
        shiori_api::FieldSourceKind::Import
    );

    // Permission tiers.
    let denied_ro = expect_api_error(ro_client.call_value(
        "assets.update_metadata",
        json!({"items":[{"asset_id": seeded.asset_id, "expected_metadata_revision": 1, "patch": {"title": "x"}}]}),
        None,
    ));
    assert_eq!(denied_ro.code, ErrorCode::CapabilityRequired);
    assert_eq!(
        denied_ro
            .details
            .get("required_tier")
            .and_then(Value::as_str),
        Some("metadata_write")
    );

    // Dry run does not persist or consume idempotency.
    let dry = mw_client
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: Some(true),
                items: vec![shiori_api::UpdateMetadataItem {
                    asset_id: seeded.asset_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: Some(seeded.version_id.clone()),
                    patch: MetadataPatch {
                        title: Some("新标题".to_string()),
                        ..MetadataPatch::default()
                    },
                    mode: None,
                }],
                atomic: None,
            },
            Some("meta-dry-key"),
        )
        .expect("dry run");
    assert!(dry.dry_run);
    assert_eq!(
        dry.items[0].status,
        shiori_api::UpdateMetadataItemStatus::WouldUpdate
    );
    assert!(!dry.items[0].applied);
    assert_eq!(dry.items[0].changed_fields, vec!["title"]);
    assert_eq!(dry.items[0].metadata_revision, Some(1));
    assert!(dry.items[0].metadata.is_some());
    {
        let db = open_db(&library);
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM idempotency WHERE idempotency_key = 'meta-dry-key'"
            ),
            0
        );
    }

    // Real update: patch merge, tags add/remove, field sources and history.
    let patch: MetadataPatch = serde_json::from_value(json!({
        "title": "新标题",
        "tags_add": ["新", "灰白"],
        "tags_remove": ["爆发"],
    }))
    .unwrap();
    let audit_before = {
        let db = open_db(&library);
        audit_count(&db, "assets.update_metadata")
    };
    let updated = mw_client
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::UpdateMetadataItem {
                    asset_id: seeded.asset_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: Some(seeded.version_id.clone()),
                    patch,
                    mode: None,
                }],
                atomic: None,
            },
            Some("meta-key"),
        )
        .expect("update metadata");
    assert!(!updated.dry_run);
    assert_eq!(updated.status, shiori_api::BatchStatus::Succeeded);
    let item = &updated.items[0];
    assert!(item.ok);
    assert!(item.applied);
    assert_eq!(item.status, shiori_api::UpdateMetadataItemStatus::Updated);
    assert_eq!(item.changed_fields, vec!["title", "tags"]);
    assert_eq!(item.metadata_revision, Some(2));
    let view = item.metadata.as_ref().expect("metadata view");
    assert_eq!(view.revision, 2);
    assert_eq!(view.fields.title.as_deref(), Some("新标题"));
    assert_eq!(view.fields.tags, vec!["向上爆发", "灰白", "新"]);
    assert_eq!(view.history.len(), 2);
    assert_eq!(view.history[1].revision, 2);
    assert_eq!(view.history[1].changes.len(), 2);
    assert_eq!(view.history[1].changes[0].field, "title");
    assert_eq!(view.history[1].changes[1].field, "tags");
    let title_source = view.field_sources.get("title").expect("title source");
    assert_eq!(title_source.kind, shiori_api::FieldSourceKind::Ai);
    assert_eq!(title_source.principal_id.as_deref(), Some("meta-mw"));
    assert_eq!(
        title_source.session_id.as_deref(),
        Some(mw.session.session_id.as_str())
    );
    assert_eq!(title_source.adapter.as_deref(), Some("mcp"));
    assert_eq!(
        title_source.based_on_version_id.as_deref(),
        Some(seeded.version_id.as_str())
    );
    assert_eq!(
        view.field_sources.get("title").unwrap().written_at,
        view.history[1].at
    );
    {
        let db = open_db(&library);
        assert_eq!(audit_count(&db, "assets.update_metadata"), audit_before + 1);
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM idempotency WHERE idempotency_key = 'meta-key' AND principal = '{}'",
                    mw.session.session_id
                )
            ),
            1
        );
    }
    let events = admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(500),
        })
        .unwrap();
    assert!(events.events.iter().any(|event| {
        event.event_type == "asset.metadata_updated"
            && event.data["asset_id"] == json!(seeded.asset_id)
    }));

    // Replaying the same key and params returns the original result.
    let replay = mw_client
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::UpdateMetadataItem {
                    asset_id: seeded.asset_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: Some(seeded.version_id.clone()),
                    patch: serde_json::from_value(json!({
                        "title": "新标题",
                        "tags_add": ["新", "灰白"],
                        "tags_remove": ["爆发"],
                    }))
                    .unwrap(),
                    mode: None,
                }],
                atomic: None,
            },
            Some("meta-key"),
        )
        .expect("replay metadata");
    assert_eq!(replay, updated);

    // Unchanged patch with same revision does not bump revision/history/audit,
    // but still records the successful response for idempotent replay.
    let audit_before_same = {
        let db = open_db(&library);
        audit_count(&db, "assets.update_metadata")
    };
    let unchanged = mw_client
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::UpdateMetadataItem {
                    asset_id: seeded.asset_id.clone(),
                    expected_metadata_revision: 2,
                    expected_version: Some(seeded.version_id.clone()),
                    patch: serde_json::from_value(json!({"title":"新标题","tags_add":["新"]}))
                        .unwrap(),
                    mode: None,
                }],
                atomic: None,
            },
            Some("meta-unchanged-key"),
        )
        .expect("unchanged metadata");
    assert_eq!(
        unchanged.items[0].status,
        shiori_api::UpdateMetadataItemStatus::Unchanged
    );
    assert!(!unchanged.items[0].applied);
    assert!(unchanged.items[0].changed_fields.is_empty());
    assert_eq!(unchanged.items[0].metadata_revision, Some(2));
    {
        let db = open_db(&library);
        assert_eq!(
            audit_count(&db, "assets.update_metadata"),
            audit_before_same
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM idempotency WHERE idempotency_key = 'meta-unchanged-key'"
            ),
            1
        );
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT metadata_revision FROM assets WHERE asset_id = '{}'",
                    seeded.asset_id
                )
            ),
            2
        );
    }
    let unchanged_replay = mw_client
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::UpdateMetadataItem {
                    asset_id: seeded.asset_id.clone(),
                    expected_metadata_revision: 2,
                    expected_version: Some(seeded.version_id.clone()),
                    patch: serde_json::from_value(json!({"title":"新标题","tags_add":["新"]}))
                        .unwrap(),
                    mode: None,
                }],
                atomic: None,
            },
            Some("meta-unchanged-key"),
        )
        .expect("unchanged metadata replay");
    assert_eq!(unchanged_replay, unchanged);

    // Per-item validation errors and partial success.
    let mixed = mw_client.call_value(
        "assets.update_metadata",
        json!({
            "items": [
                {"asset_id": seeded.asset_id, "expected_metadata_revision": 2, "patch": {"sha256": "x"}},
                {"asset_id": seeded.asset_id, "expected_metadata_revision": 2, "patch": {"title": null}},
                {"asset_id": seeded.asset_id, "expected_metadata_revision": 2, "patch": {"title": "x".repeat(257)}},
                {"asset_id": seeded.asset_id, "expected_metadata_revision": 2, "patch": {"tags_add": ["a"], "tags_remove": ["a"]}},
                {"asset_id": seeded.asset_id, "expected_metadata_revision": 2, "patch": {"summary": "合法的摘要"}},
                {"asset_id": seeded.asset_id, "expected_metadata_revision": 1, "patch": {"summary": "过期"}},
                {"asset_id": uuid::Uuid::new_v4().to_string(), "expected_metadata_revision": 1, "patch": {"title": "x"}},
            ]
        }),
        None,
    )
    .expect("mixed batch");
    assert_eq!(mixed["status"], json!("partial"));
    assert_eq!(mixed["success_count"], json!(1));
    assert_eq!(mixed["failure_count"], json!(6));
    assert_eq!(
        mixed["items"][0]["error"]["details"]["field"],
        json!("sha256")
    );
    assert_eq!(
        mixed["items"][0]["error"]["details"]["reason"],
        json!("field_not_writable")
    );
    assert_eq!(
        mixed["items"][1]["error"]["details"]["reason"],
        json!("invalid_type")
    );
    assert_eq!(
        mixed["items"][2]["error"]["details"]["reason"],
        json!("too_long")
    );
    assert_eq!(
        mixed["items"][3]["error"]["details"]["reason"],
        json!("tag_conflict")
    );
    assert_eq!(mixed["items"][4]["ok"], json!(true));
    assert_eq!(mixed["items"][4]["metadata_revision"], json!(3));
    assert_eq!(mixed["items"][5]["error"]["code"], json!("stale_revision"));
    assert_eq!(
        mixed["items"][5]["error"]["details"]["current"]["metadata_revision"],
        json!(3)
    );
    assert!(mixed["items"][5]["error"]["details"]["current"]["metadata"].is_object());
    assert_eq!(mixed["items"][6]["error"]["code"], json!("not_found"));

    let stale_version = mw_client
        .call_value(
            "assets.update_metadata",
            json!({"items":[{
                "asset_id": seeded.asset_id,
                "expected_metadata_revision": 3,
                "expected_version": uuid::Uuid::new_v4().to_string(),
                "patch": {"notes": "version check"}
            }]}),
            None,
        )
        .expect("stale version batch");
    assert_eq!(
        stale_version["items"][0]["error"]["code"],
        json!("stale_version")
    );
    assert_eq!(
        stale_version["items"][0]["error"]["details"]["current"]["current_version_id"],
        json!(seeded.version_id)
    );

    // Full tier and admin are allowed; trashed and purged assets are rejected.
    let full_ok = fw_client
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: Some(true),
                items: vec![shiori_api::UpdateMetadataItem {
                    asset_id: seeded.asset_id.clone(),
                    expected_metadata_revision: 3,
                    expected_version: None,
                    patch: serde_json::from_value(json!({"notes": "OK"})).unwrap(),
                    mode: None,
                }],
                atomic: None,
            },
            None,
        )
        .expect("full tier update");
    assert_eq!(
        full_ok.items[0].status,
        shiori_api::UpdateMetadataItemStatus::WouldUpdate
    );
    let admin_ok = admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: Some(true),
                items: vec![shiori_api::UpdateMetadataItem {
                    asset_id: seeded.asset_id.clone(),
                    expected_metadata_revision: 3,
                    expected_version: None,
                    patch: serde_json::from_value(json!({"notes": "OK"})).unwrap(),
                    mode: None,
                }],
                atomic: None,
            },
            None,
        )
        .expect("admin update");
    assert_eq!(
        admin_ok.items[0].status,
        shiori_api::UpdateMetadataItemStatus::WouldUpdate
    );

    admin
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: second.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash second");
    let trashed_batch = mw_client
        .call_value(
            "assets.update_metadata",
            json!({"items":[{"asset_id": second.asset_id, "expected_metadata_revision": 1, "patch": {"title": "x"}}]}),
            None,
        )
        .expect("trashed batch returns per-item error");
    assert_eq!(
        trashed_batch["items"][0]["error"]["code"],
        json!("conflict")
    );
    assert_eq!(
        trashed_batch["items"][0]["error"]["details"]["reason"],
        json!("asset_not_active")
    );

    // Older selected version still returns current metadata.
    let old_version_view = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: Some(seeded.version_id.clone()),
            }],
            include_suggestions: None,
        })
        .expect("old version get")
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(old_version_view.selected_version_id, seeded.version_id);
    assert_eq!(old_version_view.metadata_revision, 3);

    proc.stop();
}

// ---------------------------------------------------------------------------
// Lifecycle, retention and GC
// ---------------------------------------------------------------------------

#[test]
fn lifecycle_retention_gc_and_orphan_cleanup() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let second = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    assert_eq!(seeded.blob_sha256, second.blob_sha256);
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let fw = issue_session(&mut admin, "gc-fw", CapabilityTier::FullContentWrite);
    let mut fw_client = ApiClient::connect_data(&runtime, &fw.token).unwrap();

    // Dry-run trash reports planned purge_after without writing.
    let dry = fw_client
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: Some(true),
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: Some(seeded.version_id.clone()),
                    placement: None,
                }],
            },
            None,
        )
        .expect("dry trash");
    assert!(dry.dry_run);
    assert_eq!(
        dry.items[0].status,
        shiori_api::LifecycleItemStatus::WouldTrash
    );
    assert!(!dry.items[0].applied);
    assert!(dry.items[0].changed);
    assert_eq!(
        dry.items[0].lifecycle.as_ref().unwrap().status,
        shiori_api::LifecycleState::Active
    );
    let planned_purge = dry.items[0].purge_after.clone().expect("planned purge");

    let trashed = fw_client
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: Some(seeded.version_id.clone()),
                    placement: None,
                }],
            },
            Some("trash-key"),
        )
        .expect("trash");
    assert_eq!(trashed.status, shiori_api::BatchStatus::Succeeded);
    let item = &trashed.items[0];
    assert!(item.ok && item.applied && item.changed);
    assert_eq!(item.status, shiori_api::LifecycleItemStatus::Trashed);
    let lifecycle = item.lifecycle.as_ref().unwrap();
    assert_eq!(lifecycle.status, shiori_api::LifecycleState::Trashed);
    let trashed_at = lifecycle.trashed_at.clone().unwrap();
    let purge_after = lifecycle.purge_after.clone().unwrap();
    assert_eq!(Some(&planned_purge), item.purge_after.as_ref());
    assert_eq!(purge_after, planned_purge);
    assert_eq!(chrono_delta_seconds(&trashed_at, &purge_after), 604800);
    let replay = fw_client
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: Some(seeded.version_id.clone()),
                    placement: None,
                }],
            },
            Some("trash-key"),
        )
        .expect("trash replay");
    assert_eq!(replay, trashed);

    // Trashing again is unchanged and preserves original timestamps.
    let again = fw_client
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash again");
    assert_eq!(
        again.items[0].status,
        shiori_api::LifecycleItemStatus::Unchanged
    );
    assert!(!again.items[0].changed && !again.items[0].applied);
    assert_eq!(
        again.items[0]
            .lifecycle
            .as_ref()
            .unwrap()
            .purge_after
            .as_deref(),
        Some(purge_after.as_str())
    );

    // Assets.get exposes trashed lifecycle; metadata write rejects trashed.
    let view = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(view.lifecycle.status, shiori_api::LifecycleState::Trashed);
    assert_eq!(
        view.lifecycle.purge_after.as_deref(),
        Some(purge_after.as_str())
    );
    let conflict = admin.call_value(
        "assets.update_metadata",
        json!({"items":[{"asset_id": seeded.asset_id, "expected_metadata_revision": 1, "patch": {"title": "x"}}]}),
        None,
    );
    match conflict {
        Ok(value) => {
            let error = &value["items"][0]["error"];
            assert_eq!(error["code"], json!("conflict"));
            assert_eq!(error["details"]["reason"], json!("asset_not_active"));
        }
        Err(other) => panic!("unexpected error: {other:?}"),
    }

    // Dry-run restore reports current lifecycle and no purge_after.
    let dry_restore = fw_client
        .assets_restore(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: Some(true),
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("dry restore");
    assert_eq!(
        dry_restore.items[0].status,
        shiori_api::LifecycleItemStatus::WouldRestore
    );
    assert_eq!(
        dry_restore.items[0].lifecycle.as_ref().unwrap().status,
        shiori_api::LifecycleState::Trashed
    );
    assert!(dry_restore.items[0].purge_after.is_none());

    let restored = fw_client
        .assets_restore(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: Some(seeded.version_id.clone()),
                    placement: None,
                }],
            },
            None,
        )
        .expect("restore");
    assert_eq!(
        restored.items[0].status,
        shiori_api::LifecycleItemStatus::Restored
    );
    assert!(restored.items[0].applied && restored.items[0].changed);
    assert_eq!(
        restored.items[0].lifecycle.as_ref().unwrap().status,
        shiori_api::LifecycleState::Active
    );
    let restored_again = fw_client
        .assets_restore(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("restore again");
    assert_eq!(
        restored_again.items[0].status,
        shiori_api::LifecycleItemStatus::Unchanged
    );

    // Stale expected_version in a batch is per-item and does not block others.
    let partial = fw_client
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![
                    shiori_api::LifecycleItemRequest {
                        asset_id: seeded.asset_id.clone(),
                        expected_version: Some(uuid::Uuid::new_v4().to_string()),
                        placement: None,
                    },
                    shiori_api::LifecycleItemRequest {
                        asset_id: second.asset_id.clone(),
                        expected_version: Some(second.version_id.clone()),
                        placement: None,
                    },
                ],
            },
            None,
        )
        .expect("partial trash");
    assert_eq!(partial.status, shiori_api::BatchStatus::Partial);
    assert_eq!(partial.success_count, 1);
    assert_eq!(partial.failure_count, 1);
    assert_eq!(
        partial.items[0].error.as_ref().unwrap().code,
        ErrorCode::StaleVersion
    );
    assert_eq!(
        partial.items[0]
            .error
            .as_ref()
            .unwrap()
            .details
            .get("current")
            .unwrap()["current_version_id"],
        json!(seeded.version_id)
    );

    // Both assets still share their blob; trashing/purging one must not remove it.
    admin
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .unwrap();
    {
        let db = open_db(&library);
        db.execute(
            "UPDATE assets SET purge_after_epoch = 1, purge_after = '2000-01-01T00:00:00Z' WHERE asset_id IN (?1, ?2)",
            [&seeded.asset_id, &second.asset_id],
        )
        .unwrap();
    }
    let gc_first = admin
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(0),
            },
            Some("gc-shared"),
        )
        .expect("gc shared");
    assert!(gc_first.removed_blobs >= 1);
    // The shared blob is still referenced by the active asset until it is purged.
    // Both assets were trashed and set expired above, so both purge now and the
    // unreferenced blob is collected.
    assert_eq!(
        gc_first.removed_blob_hashes,
        vec![seeded.blob_sha256.clone()]
    );
    assert!(!blob_path(&library, &seeded.blob_sha256).exists());
    // Replaying GC with the same key returns the original counts.
    let gc_replay = admin
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(0),
            },
            Some("gc-shared"),
        )
        .expect("gc replay");
    assert_eq!(gc_replay, gc_first);

    // Purged assets are not found for get or content.read.
    for (id, version) in [
        (&seeded.asset_id, &seeded.version_id),
        (&second.asset_id, &second.version_id),
    ] {
        let get = admin
            .assets_get(&AssetsGetParams {
                items: vec![AssetGetRequest {
                    asset_id: id.clone(),
                    version_id: None,
                }],
                include_suggestions: None,
            })
            .unwrap();
        assert_eq!(
            get.items[0].error.as_ref().unwrap().code,
            ErrorCode::NotFound
        );
        let read = expect_api_error(admin.content_read(&ContentReadParams {
            ordinal: None,
            asset_id: id.clone(),
            version_id: Some(version.clone()),
            file_role: None,
            offset: None,
            max_bytes: None,
        }));
        assert_eq!(read.code, ErrorCode::NotFound);
    }

    // Orphan blobs and stale tmp files respect min_age and protection rules.
    let orphan_hash = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    let orphan_path = blob_path(&library, orphan_hash);
    fs::create_dir_all(orphan_path.parent().unwrap()).unwrap();
    fs::write(&orphan_path, b"orphan").unwrap();
    let tmp_residue = library.join("tmp").join("stale-residue.tmp");
    fs::write(&tmp_residue, b"residue").unwrap();
    let gc_keep_young = admin
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(3600),
            },
            None,
        )
        .expect("gc young");
    assert_eq!(gc_keep_young.removed_blobs, 0);
    assert!(orphan_path.exists());
    assert!(tmp_residue.exists());
    let gc_clean = admin
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(0),
            },
            None,
        )
        .expect("gc clean");
    assert_eq!(gc_clean.removed_blobs, 1);
    assert_eq!(gc_clean.removed_blob_hashes, vec![orphan_hash.to_string()]);
    assert_eq!(gc_clean.removed_tmp_files, 1);
    assert!(!orphan_path.exists());
    assert!(!tmp_residue.exists());

    // Capability checks for lifecycle commands.
    let ro = issue_session(&mut admin, "gc-ro", CapabilityTier::ReadOnly);
    let mut ro_client = ApiClient::connect_data(&runtime, &ro.token).unwrap();
    let denied = expect_api_error(ro_client.call_value(
        "assets.trash",
        json!({"items":[{"asset_id": seeded.asset_id}]}),
        None,
    ));
    assert_eq!(denied.code, ErrorCode::CapabilityRequired);

    proc.stop();
}

fn parse_rfc3339_seconds(value: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(value)
        .expect("rfc3339")
        .timestamp()
}

fn chrono_delta_seconds(a: &str, b: &str) -> i64 {
    parse_rfc3339_seconds(b) - parse_rfc3339_seconds(a)
}

// ---------------------------------------------------------------------------
// Import roots and idempotency
// ---------------------------------------------------------------------------

#[test]
fn import_roots_validation_crud_and_idempotency() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let ro = issue_session(&mut admin, "root-ro", CapabilityTier::ReadOnly);
    let mut ro_client = ApiClient::connect_data(&runtime, &ro.token).unwrap();

    // Relative path is rejected with the contract details.
    let relative = expect_api_error(admin.call_value(
        "admin.import_root.add",
        json!({"path": "samples"}),
        None,
    ));
    assert_eq!(relative.code, ErrorCode::InvalidRequest);
    assert_eq!(
        relative.details.get("field").and_then(Value::as_str),
        Some("path")
    );
    assert_eq!(
        relative.details.get("reason").and_then(Value::as_str),
        Some("not_absolute_or_missing")
    );
    // Library and runtime directories cannot be import roots.
    let inside = expect_api_error(admin.call_value(
        "admin.import_root.add",
        json!({"path": library.to_string_lossy()}),
        None,
    ));
    assert_eq!(inside.code, ErrorCode::InvalidRequest);

    let added = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: samples_root.to_string_lossy().into_owned(),
                label: Some("samples".to_string()),
            },
            Some("root-key"),
        )
        .expect("add root");
    assert_eq!(added.root.label.as_deref(), Some("samples"));
    assert_eq!(
        added.root.path,
        fs::canonicalize(&samples_root).unwrap().to_string_lossy()
    );
    let replay = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: samples_root.to_string_lossy().into_owned(),
                label: Some("samples".to_string()),
            },
            Some("root-key"),
        )
        .expect("replay root add");
    assert_eq!(replay, added);
    let conflict = expect_api_error(admin.call_value(
        "admin.import_root.add",
        json!({"path": samples_root.to_string_lossy(), "label": "other"}),
        Some("root-key"),
    ));
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(
        conflict.details.get("reason").and_then(Value::as_str),
        Some("idempotency_key_reused_with_different_params")
    );
    let duplicate = expect_api_error(admin.admin_import_root_add(
        &AddImportRootParams {
            path: samples_root.to_string_lossy().into_owned(),
            label: None,
        },
        None,
    ));
    assert_eq!(duplicate.code, ErrorCode::Conflict);
    assert_eq!(
        duplicate.details.get("reason").and_then(Value::as_str),
        Some("import_root_exists")
    );
    let listed = admin.admin_import_root_list().expect("list roots");
    assert_eq!(listed.roots.len(), 1);
    assert_eq!(listed.roots[0].root_id, added.root.root_id);

    let denied = expect_api_error(ro_client.call_value("admin.import_root.list", json!({}), None));
    assert_eq!(denied.code, ErrorCode::CapabilityRequired);

    let removed = admin
        .admin_import_root_remove(
            &shiori_api::RemoveImportRootParams {
                root_id: added.root.root_id.clone(),
            },
            Some("remove-key"),
        )
        .expect("remove root");
    assert!(removed.removed);
    assert_eq!(removed.root_id, added.root.root_id);
    let removed_replay = admin
        .admin_import_root_remove(
            &shiori_api::RemoveImportRootParams {
                root_id: added.root.root_id.clone(),
            },
            Some("remove-key"),
        )
        .expect("replay remove");
    assert_eq!(removed_replay, removed);
    let missing = expect_api_error(admin.admin_import_root_remove(
        &shiori_api::RemoveImportRootParams {
            root_id: added.root.root_id.clone(),
        },
        None,
    ));
    assert_eq!(missing.code, ErrorCode::NotFound);
    assert!(admin.admin_import_root_list().unwrap().roots.is_empty());

    proc.stop();
}

// ---------------------------------------------------------------------------
// Derived pause / resume
// ---------------------------------------------------------------------------

#[test]
fn derived_pause_and_resume_gate_outbox_consumer() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);

    // Wait for the seed outbox entry to be processed before pausing.
    wait_until(Duration::from_secs(5), || {
        let db = open_db(&library);
        count(
            &db,
            "SELECT COUNT(*) FROM derived_outputs WHERE output_kind = 'version_stats'",
        ) >= 1
    });
    // The initial seed outbox may have been acknowledged already; create a fresh
    // pending entry while paused.
    let paused = admin
        .admin_maintenance_pause_derived(Some("pause-key"))
        .expect("pause derived");
    assert!(paused.derived_paused);
    assert!(admin.server_info().expect("server info").derived_paused);
    let replay_pause = admin
        .admin_maintenance_pause_derived(Some("pause-key"))
        .expect("pause replay");
    assert_eq!(replay_pause, paused);
    let replaced = admin
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                asset_id: seeded.asset_id.clone(),
                expected_version: seeded.version_id.clone(),
                root_id: Some(root_id.clone()),
                source: "a/upward_burst.png".to_string(),
                frame_structure: None,
                dry_run: None,
                files: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace while paused");
    let new_version = replaced.new_version_id.expect("new version");
    let output_before = {
        let db = open_db(&library);
        count(
            &db,
            &format!(
                "SELECT COUNT(*) FROM derived_outputs WHERE version_id = '{}'",
                new_version
            ),
        )
    };
    std::thread::sleep(Duration::from_millis(300));
    let (output_after_pause, pending_after_pause) = {
        let db = open_db(&library);
        (
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM derived_outputs WHERE version_id = '{}'",
                    new_version
                ),
            ),
            count(
                &db,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
            ),
        )
    };
    assert_eq!(output_before, 0);
    assert_eq!(output_after_pause, 0);
    assert!(pending_after_pause >= 1);
    // Authoritative commands and queries continue while paused.
    let current = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert_eq!(
        current.items[0].asset.as_ref().unwrap().selected_version_id,
        new_version
    );

    let resumed = admin
        .admin_maintenance_resume_derived(Some("resume-key"))
        .expect("resume derived");
    assert!(!resumed.derived_paused);
    assert!(!admin.server_info().unwrap().derived_paused);
    wait_until(Duration::from_secs(5), || {
        let db = open_db(&library);
        count(
            &db,
            &format!(
                "SELECT COUNT(*) FROM derived_outputs WHERE version_id = '{}'",
                new_version
            ),
        ) == 2
            && count(
                &db,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
            ) == 0
    });
    let files = derived_files(&library);
    let stats_dir = library.join("derived").join("stats");
    assert!(files.iter().any(|path| path.starts_with(&stats_dir)));

    proc.stop();
}

// ---------------------------------------------------------------------------
// assets.replace_content dry-run, permissions, validation and versioning
// ---------------------------------------------------------------------------

#[test]
fn replace_content_dry_run_warnings_and_permissions() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    // A symlink escaping the root and a missing source for per-source errors.
    #[cfg(unix)]
    {
        let outside = samples_root.parent().unwrap().join("outside.png");
        fs::copy(samples_root.join("d/upward_burst.png"), &outside).unwrap();
        std::os::unix::fs::symlink(&outside, samples_root.join("escape.png")).unwrap();
    }
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let ro = issue_session(&mut admin, "rc-ro", CapabilityTier::ReadOnly);
    let mw = issue_session(&mut admin, "rc-mw", CapabilityTier::MetadataWrite);
    let fw = issue_session(&mut admin, "rc-fw", CapabilityTier::FullContentWrite);
    let mut ro_client = ApiClient::connect_data(&runtime, &ro.token).unwrap();
    let mut mw_client = ApiClient::connect_data(&runtime, &mw.token).unwrap();
    let mut fw_client = ApiClient::connect_data(&runtime, &fw.token).unwrap();

    let base_params = shiori_api::ReplaceContentParams {
        asset_id: seeded.asset_id.clone(),
        expected_version: seeded.version_id.clone(),
        root_id: Some(root_id.clone()),
        source: "a/upward_burst.png".to_string(),
        frame_structure: None,
        dry_run: None,
        files: None,
        upload_id: None,
        reuse_frame_structure: None,
    };
    let denied_ro = expect_api_error(ro_client.assets_replace_content(&base_params, None));
    assert_eq!(denied_ro.code, ErrorCode::CapabilityRequired);
    assert_eq!(
        denied_ro
            .details
            .get("required_tier")
            .and_then(Value::as_str),
        Some("full_content_write")
    );
    let denied_mw = expect_api_error(mw_client.assets_replace_content(&base_params, None));
    assert_eq!(denied_mw.code, ErrorCode::CapabilityRequired);

    // Dry-run grid replacement plans a frame sequence and writes nothing.
    let grid_params = shiori_api::ReplaceContentParams {
        frame_structure: Some(samples::sample_frame_structure(SampleCode::A)),
        dry_run: Some(true),
        upload_id: None,
        reuse_frame_structure: None,
        ..base_params.clone()
    };
    let dry = fw_client
        .assets_replace_content(&grid_params, Some("rc-dry-key"))
        .expect("dry replace");
    assert!(dry.dry_run);
    assert!(!dry.applied);
    assert_eq!(dry.previous_version_id, seeded.version_id);
    assert_eq!(dry.current_version_id, seeded.version_id);
    assert!(dry.new_version_id.is_none());
    assert!(dry.version.is_none());
    let plan = dry.plan.expect("plan");
    assert_eq!(plan.asset_class, shiori_api::AssetClass::FrameSequence);
    assert_eq!(plan.technical_facts.source_width, 256);
    assert_eq!(plan.technical_facts.source_height, 128);
    assert_eq!(plan.technical_facts.transparent_pixel_count, 30402);
    assert!(plan.technical_facts.has_alpha_channel);
    assert_eq!(plan.frame_map.frames.len(), 8);
    assert_eq!(plan.frame_structure_summary.playback_frame_count, Some(7));
    assert_eq!(plan.frame_structure_summary.fps, Some(12.0));
    assert_eq!(plan.frame_structure_summary.loop_play, Some(false));
    assert_eq!(plan.sequences.len(), 1);
    assert!(
        dry.warnings
            .iter()
            .any(|warning: &ImportWarning| warning.code == "empty_slot_not_in_sequence")
    );
    {
        let db = open_db(&library);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM asset_versions"), 1);
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM idempotency WHERE idempotency_key = 'rc-dry-key'"
            ),
            0
        );
        assert_eq!(audit_count(&db, "assets.replace_content"), 0);
        assert!(
            !blob_path(
                &library,
                "04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d"
            )
            .exists()
        );
        let tmp_entries = fs::read_dir(library.join("tmp")).unwrap().count();
        assert_eq!(tmp_entries, 0);
    }

    // The dry-run key was not consumed: a formal request can use it.
    let formal = fw_client
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                dry_run: None,
                upload_id: None,
                reuse_frame_structure: None,
                ..grid_params.clone()
            },
            Some("rc-dry-key"),
        )
        .expect("formal replace with dry key");
    assert!(formal.applied);
    assert!(!formal.dry_run);
    let new_version_id = formal.new_version_id.clone().expect("new version id");
    assert_eq!(formal.current_version_id, new_version_id);
    assert_eq!(formal.previous_version_id, seeded.version_id);
    let version = formal.version.as_ref().expect("version view");
    assert_eq!(version.version_number, 2);
    assert_eq!(version.origin, shiori_api::VersionOrigin::ReplaceContent);
    assert_eq!(version.file_refs.len(), 1);
    assert_eq!(version.file_refs[0].role, shiori_api::FileRole::Primary);
    assert_eq!(version.file_refs[0].name, "upward_burst.png");
    assert_eq!(version.frame_map.mode, FrameStructureMode::Grid);
    assert_eq!(version.frame_map.frames.len(), 8);
    assert_eq!(
        version.frame_structure_summary.playback_frame_count,
        Some(7)
    );
    assert!(
        formal
            .warnings
            .iter()
            .any(|w| w.code == "empty_slot_not_in_sequence")
    );
    let replay = fw_client
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                dry_run: None,
                upload_id: None,
                reuse_frame_structure: None,
                ..grid_params.clone()
            },
            Some("rc-dry-key"),
        )
        .expect("replay formal");
    assert_eq!(replay, formal);

    // Asset metadata stays untouched by content replacement.
    let view = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(view.asset_class, shiori_api::AssetClass::FrameSequence);
    assert_eq!(view.metadata_revision, 1);
    assert_eq!(view.metadata.history.len(), 1);
    assert_eq!(view.selected_version_id, new_version_id);

    // Old version remains readable with its original single frame map.
    let old_view = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: Some(seeded.version_id.clone()),
            }],
            include_suggestions: None,
        })
        .unwrap()
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(old_view.version.frame_map.mode, FrameStructureMode::Single);
    assert_eq!(old_view.version.version_number, 1);

    // Validation errors do not alter state or leave blobs behind.
    let stale = expect_api_error(fw_client.assets_replace_content(
        &shiori_api::ReplaceContentParams {
            expected_version: seeded.version_id.clone(),
            upload_id: None,
            reuse_frame_structure: None,
            ..base_params.clone()
        },
        None,
    ));
    assert_eq!(stale.code, ErrorCode::StaleVersion);
    assert_eq!(
        stale.details["current"]["current_version_id"],
        json!(new_version_id)
    );
    assert_eq!(stale.details["current"]["version_number"], json!(2));

    let generic_bad = fw_client.call_value(
        "assets.replace_content",
        json!({
            "asset_id": seeded.asset_id,
            "expected_version": new_version_id,
            "root_id": root_id,
            "source": "d/upward_burst.png",
            "frame_structure": {"mode":"explicit"}
        }),
        None,
    );
    let err = expect_api_error(generic_bad);
    assert_eq!(err.code, ErrorCode::InvalidRequest);
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("missing_field")
    );

    let out_of_bounds = fw_client.call_value(
        "assets.replace_content",
        json!({
            "asset_id": seeded.asset_id,
            "expected_version": new_version_id,
            "root_id": root_id,
            "source": "d/upward_burst.png",
            "frame_structure": samples::sample_frame_structure(SampleCode::A)
        }),
        None,
    );
    let err = expect_api_error(out_of_bounds);
    assert_eq!(err.code, ErrorCode::InvalidRequest);
    assert_eq!(
        err.details.get("reason").and_then(Value::as_str),
        Some("grid_out_of_bounds")
    );
    assert_eq!(
        err.details.get("slot_index").and_then(Value::as_u64),
        Some(1)
    );

    let current_params = shiori_api::ReplaceContentParams {
        expected_version: new_version_id.clone(),
        upload_id: None,
        reuse_frame_structure: None,
        ..base_params.clone()
    };
    let missing = expect_api_error(fw_client.assets_replace_content(
        &shiori_api::ReplaceContentParams {
            source: "a/does_not_exist.png".to_string(),
            upload_id: None,
            reuse_frame_structure: None,
            ..current_params.clone()
        },
        None,
    ));
    assert_eq!(missing.code, ErrorCode::NotFound);
    for bad_source in ["../outside.png", "/etc/passwd", "a/../../outside.png"] {
        let rejected = expect_api_error(fw_client.assets_replace_content(
            &shiori_api::ReplaceContentParams {
                source: bad_source.to_string(),
                upload_id: None,
                reuse_frame_structure: None,
                ..current_params.clone()
            },
            None,
        ));
        assert_eq!(rejected.code, ErrorCode::OutOfScope, "source {bad_source}");
        assert_eq!(
            rejected.details.get("reason").and_then(Value::as_str),
            Some("source_outside_root"),
            "source {bad_source}"
        );
    }
    #[cfg(unix)]
    {
        let escape = expect_api_error(fw_client.assets_replace_content(
            &shiori_api::ReplaceContentParams {
                source: "escape.png".to_string(),
                upload_id: None,
                reuse_frame_structure: None,
                ..current_params.clone()
            },
            None,
        ));
        assert_eq!(escape.code, ErrorCode::OutOfScope);
        assert_eq!(
            escape.details.get("reason").and_then(Value::as_str),
            Some("source_outside_root")
        );
    }
    let bad_root = expect_api_error(fw_client.assets_replace_content(
        &shiori_api::ReplaceContentParams {
            root_id: Some(uuid::Uuid::new_v4().to_string()),
            upload_id: None,
            reuse_frame_structure: None,
            ..current_params.clone()
        },
        None,
    ));
    assert_eq!(bad_root.code, ErrorCode::NotFound);

    // Idempotency reuse with different params conflicts.
    let conflict = expect_api_error(fw_client.assets_replace_content(
        &shiori_api::ReplaceContentParams {
            source: "b/upward_burst.png".to_string(),
            dry_run: None,
            upload_id: None,
            reuse_frame_structure: None,
            ..base_params.clone()
        },
        Some("rc-dry-key"),
    ));
    assert_eq!(conflict.code, ErrorCode::Conflict);
    assert_eq!(
        conflict.details.get("reason").and_then(Value::as_str),
        Some("idempotency_key_reused_with_different_params")
    );

    // Trashed assets reject content replacement.
    fw_client
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .unwrap();
    let inactive = expect_api_error(fw_client.assets_replace_content(
        &shiori_api::ReplaceContentParams {
            expected_version: new_version_id.clone(),
            upload_id: None,
            reuse_frame_structure: None,
            ..base_params.clone()
        },
        None,
    ));
    assert_eq!(inactive.code, ErrorCode::Conflict);
    assert_eq!(
        inactive.details.get("reason").and_then(Value::as_str),
        Some("asset_not_active")
    );

    proc.stop();
}

// ---------------------------------------------------------------------------
// Concurrency, versions and same-blob versions
// ---------------------------------------------------------------------------

#[test]
fn concurrent_replace_conflicts_and_versions_preserve_history() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let s1 = issue_session(&mut admin, "race-1", CapabilityTier::FullContentWrite);
    let s2 = issue_session(&mut admin, "race-2", CapabilityTier::FullContentWrite);

    let params = shiori_api::ReplaceContentParams {
        asset_id: seeded.asset_id.clone(),
        expected_version: seeded.version_id.clone(),
        root_id: Some(root_id.clone()),
        source: "a/upward_burst.png".to_string(),
        frame_structure: None,
        dry_run: None,
        files: None,
        upload_id: None,
        reuse_frame_structure: None,
    };
    let results = std::thread::scope(|scope| {
        let handles: Vec<_> = [s1.token.clone(), s2.token.clone()]
            .into_iter()
            .map(|token| {
                let runtime = runtime.clone();
                let params = params.clone();
                scope.spawn(move || {
                    let mut client = ApiClient::connect_data(&runtime, &token).unwrap();
                    client.assets_replace_content(&params, None)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect::<Vec<_>>()
    });
    let successes: Vec<_> = results.iter().filter(|result| result.is_ok()).collect();
    let errors: Vec<_> = results.iter().filter(|result| result.is_err()).collect();
    assert_eq!(
        successes.len(),
        1,
        "exactly one concurrent replacement must win"
    );
    assert_eq!(errors.len(), 1);
    let winner = successes[0].as_ref().unwrap().clone();
    let new_version = winner.new_version_id.clone().unwrap();
    let error = match errors[0] {
        Err(ClientError::Api(error)) => error.clone(),
        other => panic!("unexpected loser result: {other:?}"),
    };
    assert_eq!(error.code, ErrorCode::StaleVersion);
    assert_eq!(
        error.details["current"]["current_version_id"],
        json!(new_version)
    );
    assert_eq!(error.details["current"]["version_number"], json!(2));

    // Same blob again still creates a new immutable version.
    let second_replace = admin
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                expected_version: new_version.clone(),
                upload_id: None,
                reuse_frame_structure: None,
                ..params.clone()
            },
            None,
        )
        .expect("same blob replace");
    let third_version = second_replace.new_version_id.clone().unwrap();
    assert_ne!(third_version, new_version);
    assert_eq!(second_replace.version.as_ref().unwrap().version_number, 3);
    assert_eq!(
        second_replace
            .version
            .as_ref()
            .unwrap()
            .technical_facts
            .sha256,
        winner.version.as_ref().unwrap().technical_facts.sha256
    );

    // Frame structure change (single -> grid) creates another version while
    // old versions keep their frame maps.
    let grid_replace = admin
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                expected_version: third_version.clone(),
                frame_structure: Some(samples::sample_frame_structure(SampleCode::A)),
                upload_id: None,
                reuse_frame_structure: None,
                ..params.clone()
            },
            None,
        )
        .expect("grid replace");
    let fourth_version = grid_replace.new_version_id.clone().unwrap();
    assert_eq!(grid_replace.version.as_ref().unwrap().version_number, 4);
    assert_eq!(
        grid_replace.version.as_ref().unwrap().frame_map.mode,
        FrameStructureMode::Grid
    );
    let views = admin
        .assets_get(&AssetsGetParams {
            items: vec![
                AssetGetRequest {
                    asset_id: seeded.asset_id.clone(),
                    version_id: Some(seeded.version_id.clone()),
                },
                AssetGetRequest {
                    asset_id: seeded.asset_id.clone(),
                    version_id: Some(new_version.clone()),
                },
                AssetGetRequest {
                    asset_id: seeded.asset_id.clone(),
                    version_id: Some(fourth_version.clone()),
                },
                AssetGetRequest {
                    asset_id: uuid::Uuid::new_v4().to_string(),
                    version_id: None,
                },
            ],
            include_suggestions: None,
        })
        .expect("get versions");
    assert_eq!(views.success_count, 3);
    assert_eq!(views.failure_count, 1);
    assert_eq!(views.status, shiori_api::BatchStatus::Partial);
    assert_eq!(
        views.items[3].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    let v1 = views.items[0].asset.as_ref().unwrap();
    let v2 = views.items[1].asset.as_ref().unwrap();
    let v4 = views.items[2].asset.as_ref().unwrap();
    assert_eq!(v1.version.frame_map.mode, FrameStructureMode::Single);
    assert_eq!(v2.version.frame_map.mode, FrameStructureMode::Single);
    assert_eq!(v4.version.frame_map.mode, FrameStructureMode::Grid);
    assert_eq!(v1.current_version_id, fourth_version);
    assert_eq!(v1.selected_version_id, seeded.version_id);
    assert_eq!(v4.asset_class, shiori_api::AssetClass::FrameSequence);

    // Selecting a different asset's version reports not_found.
    let other = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let wrong_version = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: Some(other.version_id),
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert_eq!(
        wrong_version.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );

    // Empty and oversized batches are request-level errors.
    let empty = expect_api_error(admin.assets_get(&AssetsGetParams {
        items: vec![],
        include_suggestions: None,
    }));
    assert_eq!(empty.code, ErrorCode::InvalidRequest);
    assert_eq!(
        empty.details.get("reason").and_then(Value::as_str),
        Some("empty_batch")
    );
    let too_many = vec![
        AssetGetRequest {
            asset_id: seeded.asset_id.clone(),
            version_id: None,
        };
        101
    ];
    let large = expect_api_error(admin.assets_get(&AssetsGetParams {
        items: too_many,
        include_suggestions: None,
    }));
    assert_eq!(
        large.details.get("reason").and_then(Value::as_str),
        Some("batch_too_large")
    );
    assert_eq!(
        large.details.get("max_items").and_then(Value::as_u64),
        Some(100)
    );

    proc.stop();
}

// ---------------------------------------------------------------------------
// Idempotency scope, expiry and dry-run keys
// ---------------------------------------------------------------------------

#[test]
fn idempotency_scopes_expiry_and_dry_run_consumption() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let mw_a = issue_session(&mut admin, "idem-mw-a", CapabilityTier::MetadataWrite);
    let mw_b = issue_session(&mut admin, "idem-mw-b", CapabilityTier::MetadataWrite);
    let fw = issue_session(&mut admin, "idem-fw", CapabilityTier::FullContentWrite);
    let mut a_client = ApiClient::connect_data(&runtime, &mw_a.token).unwrap();
    let mut b_client = ApiClient::connect_data(&runtime, &mw_b.token).unwrap();
    let mut fw_client = ApiClient::connect_data(&runtime, &fw.token).unwrap();

    // Same key in different principals does not collide.
    let a_update = a_client.call_value(
        "assets.update_metadata",
        json!({"items":[{"asset_id": seeded.asset_id, "expected_metadata_revision": 1, "patch": {"title": "A 标题"}}]}),
        Some("same-key"),
    ).expect("principal A update");
    assert_eq!(a_update["items"][0]["metadata_revision"], json!(2));
    let b_update = b_client.call_value(
        "assets.update_metadata",
        json!({"items":[{"asset_id": seeded.asset_id, "expected_metadata_revision": 2, "patch": {"title": "B 标题"}}]}),
        Some("same-key"),
    ).expect("principal B update with same key");
    assert_eq!(b_update["items"][0]["status"], json!("updated"));
    assert_eq!(b_update["items"][0]["metadata_revision"], json!(3));

    // Expired idempotency records are treated as a new request.
    let replace_params = shiori_api::ReplaceContentParams {
        asset_id: seeded.asset_id.clone(),
        expected_version: seeded.version_id.clone(),
        root_id: Some(root_id.clone()),
        source: "a/upward_burst.png".to_string(),
        frame_structure: None,
        dry_run: None,
        files: None,
        upload_id: None,
        reuse_frame_structure: None,
    };
    let replaced = fw_client
        .assets_replace_content(&replace_params, Some("expire-key"))
        .expect("replace with key");
    let new_version = replaced.new_version_id.clone().unwrap();
    {
        let db = open_db(&library);
        db.execute(
            "UPDATE idempotency SET expires_epoch = 1 WHERE idempotency_key = 'expire-key'",
            [],
        )
        .unwrap();
    }
    let after_expiry =
        expect_api_error(fw_client.assets_replace_content(&replace_params, Some("expire-key")));
    assert_eq!(after_expiry.code, ErrorCode::StaleVersion);
    assert_eq!(
        after_expiry.details["current"]["current_version_id"],
        json!(new_version)
    );

    // Trash idempotency returns identical stored timestamps.
    let trash_params = shiori_api::LifecycleBatchParams {
        approval_id: None,
        dry_run: None,
        items: vec![shiori_api::LifecycleItemRequest {
            asset_id: seeded.asset_id.clone(),
            expected_version: None,
            placement: None,
        }],
    };
    let trashed = fw_client
        .assets_trash(&trash_params, Some("trash-idem"))
        .expect("trash");
    let trash_replay = fw_client
        .assets_trash(&trash_params, Some("trash-idem"))
        .expect("trash replay");
    assert_eq!(trash_replay, trashed);
    let restored = fw_client
        .assets_restore(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            Some("restore-idem"),
        )
        .expect("restore");
    let restore_replay = fw_client
        .assets_restore(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: seeded.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            Some("restore-idem"),
        )
        .expect("restore replay");
    assert_eq!(restore_replay, restored);

    // Metadata idempotency replay after revision advanced still returns the
    // original stored response.
    let replay_a = a_client
        .call_value(
            "assets.update_metadata",
            json!({"items":[{"asset_id": seeded.asset_id, "expected_metadata_revision": 1, "patch": {"title": "A 标题"}}]}),
            Some("same-key"),
        )
        .expect("metadata replay");
    assert_eq!(replay_a, a_update);

    proc.stop();
}

// ---------------------------------------------------------------------------
// Fault injection: blob staged before transaction
// ---------------------------------------------------------------------------

#[test]
fn fault_import_after_blob_staged_before_tx_leaves_orphan_for_gc() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let a_sha = "04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d";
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
    let _ = admin.assets_replace_content(
        &shiori_api::ReplaceContentParams {
            asset_id: seeded.asset_id.clone(),
            expected_version: seeded.version_id.clone(),
            root_id: Some(root_id),
            source: "a/upward_burst.png".to_string(),
            frame_structure: None,
            dry_run: None,
            files: None,
            upload_id: None,
            reuse_frame_structure: None,
        },
        Some("blob-fault"),
    );
    let status = proc
        .wait_exit(Duration::from_secs(8))
        .expect("core aborted");
    assert!(!status.success());
    assert!(
        blob_path(&library, a_sha).exists(),
        "staged blob should remain on disk"
    );
    assert!(blob_path(&library, &seeded.blob_sha256).exists());

    let (proc2, mut admin2) = CoreProc::start(&library, &runtime, &log);
    let view = admin2
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get after restart");
    let asset = view.items[0].asset.as_ref().expect("asset");
    assert_eq!(asset.current_version_id, seeded.version_id);
    assert_eq!(asset.version.version_number, 1);

    // The worker retention GC automatically removes the orphaned blob.
    wait_until(Duration::from_secs(5), || {
        !blob_path(&library, a_sha).exists()
    });
    assert!(!blob_path(&library, a_sha).exists());
    assert!(blob_path(&library, &seeded.blob_sha256).exists());
    {
        let db = open_db(&library);
        assert_eq!(
            count(
                &db,
                &format!("SELECT COUNT(*) FROM blobs WHERE sha256 = '{}'", a_sha)
            ),
            0
        );
    }
    let gc = admin2
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(0),
            },
            None,
        )
        .expect("gc orphan blob");
    assert_eq!(gc.removed_blob_hashes, Vec::<String>::new());
    assert_eq!(gc.removed_blobs, 0);
    proc2.stop();
}

// ---------------------------------------------------------------------------
// GC protection for in-flight staging and placed-but-uncommitted blobs
// ---------------------------------------------------------------------------

#[test]
fn running_staging_tmp_file_survives_admin_gc() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let (_proc, mut admin) = CoreProc::start_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_BLOB_STAGING_DELAY_MS", "2000"),
        ],
    );
    let runtime_for_thread = runtime.clone();
    let params = shiori_api::ReplaceContentParams {
        asset_id: seeded.asset_id.clone(),
        expected_version: seeded.version_id.clone(),
        root_id: Some(root_id),
        source: "a/upward_burst.png".to_string(),
        frame_structure: None,
        dry_run: None,
        files: None,
        upload_id: None,
        reuse_frame_structure: None,
    };
    let handle = std::thread::spawn(move || {
        let mut client = ApiClient::connect_admin(&runtime_for_thread).expect("admin connection");
        client.assets_replace_content(&params, None)
    });

    let tmp_dir = library.join("tmp");
    let mut staged_path = None;
    wait_until(Duration::from_secs(5), || {
        if let Ok(entries) = fs::read_dir(&tmp_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("stage-") && name.ends_with(".tmp"))
                {
                    staged_path = Some(path);
                    return true;
                }
            }
        }
        false
    });
    let staged_path = staged_path.expect("staged temp path");
    let gc = admin
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(0),
            },
            None,
        )
        .expect("gc during staging");
    assert_eq!(
        gc.removed_tmp_files, 0,
        "in-flight staging temp file must be protected"
    );
    assert!(
        staged_path.exists(),
        "in-flight staging temp file must not be deleted by admin GC"
    );
    let replaced = handle
        .join()
        .expect("request thread")
        .expect("replace content succeeds");
    assert!(replaced.new_version_id.is_some());
    assert!(
        !staged_path.exists(),
        "staging temp file cleans up after success"
    );
}

#[test]
fn placed_uncommitted_blob_survives_admin_and_automatic_gc() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let a_sha = "04ca6e555d6d28bd91d495009749d285cbee2feec8c493b37243e36abdf3907d";
    let (_proc, mut admin) = CoreProc::start_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_BLOB_FINALIZE_DELAY_MS", "8000"),
        ],
    );
    let runtime_for_thread = runtime.clone();
    let params = shiori_api::ReplaceContentParams {
        asset_id: seeded.asset_id.clone(),
        expected_version: seeded.version_id.clone(),
        root_id: Some(root_id),
        source: "a/upward_burst.png".to_string(),
        frame_structure: None,
        dry_run: None,
        files: None,
        upload_id: None,
        reuse_frame_structure: None,
    };
    let handle = std::thread::spawn(move || {
        let mut client = ApiClient::connect_admin(&runtime_for_thread).expect("admin connection");
        client.assets_replace_content(&params, None)
    });

    wait_until(Duration::from_secs(5), || {
        blob_path(&library, a_sha).exists()
    });
    let gc = admin
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(0),
            },
            None,
        )
        .expect("gc during placed blob delay");
    assert_eq!(gc.removed_blobs, 0);
    assert!(gc.removed_blob_hashes.is_empty());
    assert!(
        blob_path(&library, a_sha).exists(),
        "placed but uncommitted blob must survive admin GC"
    );

    // Automatic retention GC runs periodically in the worker; an orphan tmp
    // file proves it ran while the placed blob remained protected.
    let orphan = library
        .join("tmp")
        .join(format!("auto-gc-orphan-{}.tmp", uuid::Uuid::new_v4()));
    fs::write(&orphan, b"orphan").unwrap();
    wait_until(Duration::from_secs(10), || !orphan.exists());
    assert!(
        !handle.is_finished(),
        "placed blob delay should still be in flight when automatic GC ran"
    );
    assert!(
        blob_path(&library, a_sha).exists(),
        "placed but uncommitted blob must survive automatic GC"
    );

    let replaced = handle
        .join()
        .expect("request thread")
        .expect("replace content succeeds");
    assert!(replaced.new_version_id.is_some());
    assert!(blob_path(&library, a_sha).exists());
}

// ---------------------------------------------------------------------------
// Fault injection: transaction rollback before commit
// ---------------------------------------------------------------------------

#[test]
fn fault_tx_after_authority_writes_before_commit_rolls_back_everything() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let (mut proc, mut admin) = CoreProc::start_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "tx.after_authority_writes_before_commit",
            ),
        ],
    );
    let _ = admin.assets_replace_content(
        &shiori_api::ReplaceContentParams {
            asset_id: seeded.asset_id.clone(),
            expected_version: seeded.version_id.clone(),
            root_id: Some(root_id.clone()),
            source: "a/upward_burst.png".to_string(),
            frame_structure: None,
            dry_run: None,
            files: None,
            upload_id: None,
            reuse_frame_structure: None,
        },
        Some("tx-fault"),
    );
    let status = proc
        .wait_exit(Duration::from_secs(8))
        .expect("core aborted");
    assert!(!status.success());

    {
        let db = open_db(&library);
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM asset_versions WHERE asset_id = '{}'",
                    seeded.asset_id
                )
            ),
            1
        );
        let (current, version_count): (String, i64) = db
            .query_row(
                "SELECT current_version_id, (SELECT COUNT(*) FROM asset_versions) FROM assets WHERE asset_id = ?1",
                [&seeded.asset_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(current, seeded.version_id);
        assert_eq!(version_count, 1);
        assert_eq!(audit_count(&db, "assets.replace_content"), 0);
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM events WHERE event_type = 'asset.version_created'"
            ),
            0
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM idempotency WHERE idempotency_key = 'tx-fault'"
            ),
            0
        );
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM outbox WHERE payload_json LIKE '%\"version_id\":\"%' AND payload_json NOT LIKE '%{}%'",
                    seeded.version_id
                )
            ),
            0
        );
    }

    let (proc2, mut admin2) = CoreProc::start(&library, &runtime, &log);
    let view = admin2
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get after restart");
    let asset = view.items[0].asset.as_ref().unwrap();
    assert_eq!(asset.current_version_id, seeded.version_id);
    assert_eq!(asset.version.version_number, 1);
    // The previous request's key is still unconsumed on a fresh retry.
    let retried = admin2
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                asset_id: seeded.asset_id.clone(),
                expected_version: seeded.version_id.clone(),
                root_id: Some(root_id.clone()),
                source: "a/upward_burst.png".to_string(),
                frame_structure: None,
                dry_run: None,
                files: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            Some("tx-fault"),
        )
        .expect("retry after rollback");
    assert!(retried.applied);
    assert_eq!(retried.version.as_ref().unwrap().version_number, 2);
    proc2.stop();
}

// ---------------------------------------------------------------------------
// Fault injection: committed response lost
// ---------------------------------------------------------------------------

#[test]
fn fault_response_after_commit_before_send_replays_same_version() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let (mut proc, mut admin) = CoreProc::start_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "response.after_commit_before_send",
            ),
        ],
    );
    let params = shiori_api::ReplaceContentParams {
        asset_id: seeded.asset_id.clone(),
        expected_version: seeded.version_id.clone(),
        root_id: Some(root_id),
        source: "a/upward_burst.png".to_string(),
        frame_structure: None,
        dry_run: None,
        files: None,
        upload_id: None,
        reuse_frame_structure: None,
    };
    let _ = admin.assets_replace_content(&params, Some("resp-key"));
    let status = proc
        .wait_exit(Duration::from_secs(8))
        .expect("core aborted");
    assert!(!status.success());

    let committed_version = {
        let db = open_db(&library);
        let version: String = db
            .query_row(
                "SELECT current_version_id FROM assets WHERE asset_id = ?1",
                [&seeded.asset_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_ne!(version, seeded.version_id);
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM asset_versions WHERE asset_id = '{}'",
                    seeded.asset_id
                )
            ),
            2
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM events WHERE event_type = 'asset.version_created'"
            ),
            1
        );
        assert_eq!(audit_count(&db, "assets.replace_content"), 1);
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM idempotency WHERE idempotency_key = 'resp-key'"
            ),
            1
        );
        version
    };

    let (proc2, mut admin2) = CoreProc::start(&library, &runtime, &log);
    let replay = admin2
        .assets_replace_content(&params, Some("resp-key"))
        .expect("idempotent replay");
    assert!(replay.applied);
    assert_eq!(
        replay.new_version_id.as_deref(),
        Some(committed_version.as_str())
    );
    assert_eq!(replay.current_version_id, committed_version);
    assert_eq!(
        replay.version.as_ref().unwrap().version_id,
        committed_version
    );
    {
        let db = open_db(&library);
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM asset_versions WHERE asset_id = '{}'",
                    seeded.asset_id
                )
            ),
            2
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM events WHERE event_type = 'asset.version_created'"
            ),
            1
        );
        assert_eq!(audit_count(&db, "assets.replace_content"), 1);
    }
    let different_params = expect_api_error(admin2.assets_replace_content(
        &shiori_api::ReplaceContentParams {
            source: "b/upward_burst.png".to_string(),
            upload_id: None,
            reuse_frame_structure: None,
            ..params.clone()
        },
        Some("resp-key"),
    ));
    assert_eq!(different_params.code, ErrorCode::Conflict);
    assert_eq!(
        different_params
            .details
            .get("reason")
            .and_then(Value::as_str),
        Some("idempotency_key_reused_with_different_params")
    );
    proc2.stop();
}

// ---------------------------------------------------------------------------
// Fault injection: derived output written before outbox ack
// ---------------------------------------------------------------------------

#[test]
fn fault_derived_after_output_write_before_ack_replays_single_output() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    // Start once without faults to drain the seeded outbox.
    let (proc0, _admin0) = CoreProc::start(&library, &runtime, &log);
    wait_until(Duration::from_secs(5), || {
        let db = open_db(&library);
        count(&db, "SELECT COUNT(*) FROM derived_outputs") >= 1
            && count(
                &db,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
            ) == 0
    });
    proc0.stop();
    let baseline_files = derived_files(&library).len();
    let baseline_outputs = {
        let db = open_db(&library);
        count(&db, "SELECT COUNT(*) FROM derived_outputs")
    };

    let (mut proc, mut admin) = CoreProc::start_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            (
                "SHIORI_TEST_FAULT_POINTS",
                "derived.after_output_write_before_ack",
            ),
            ("SHIORI_TEST_DERIVED_DELAY_MS", "300"),
        ],
    );
    let replaced = admin
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                asset_id: seeded.asset_id.clone(),
                expected_version: seeded.version_id.clone(),
                root_id: Some(root_id),
                source: "a/upward_burst.png".to_string(),
                frame_structure: None,
                dry_run: None,
                files: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace before derived crash");
    let new_version = replaced.new_version_id.clone().unwrap();
    let status = proc
        .wait_exit(Duration::from_secs(8))
        .expect("core aborted");
    assert!(!status.success());
    {
        let db = open_db(&library);
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM derived_outputs WHERE version_id = '{}'",
                    new_version
                )
            ),
            0
        );
        assert_eq!(
            count(
                &db,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL"
            ),
            2
        );
    }
    let files_after_crash = derived_files(&library);
    assert_eq!(files_after_crash.len(), baseline_files + 1);

    let (proc2, mut admin2) = CoreProc::start(&library, &runtime, &log);
    wait_until(Duration::from_secs(5), || {
        let db = open_db(&library);
        count(
            &db,
            &format!(
                "SELECT COUNT(*) FROM derived_outputs WHERE version_id = '{}'",
                new_version
            ),
        ) == 2
            && count(
                &db,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
            ) == 0
    });
    let db = open_db(&library);
    assert_eq!(
        count(
            &db,
            &format!(
                "SELECT COUNT(*) FROM derived_outputs WHERE version_id = '{}'",
                new_version
            )
        ),
        2
    );
    assert_eq!(
        count(&db, "SELECT COUNT(*) FROM derived_outputs"),
        baseline_outputs + 2
    );
    let files_after_replay = derived_files(&library);
    assert_eq!(files_after_replay.len(), baseline_files + 2);
    // Verify the asset still resolves and the current version is intact.
    let view = admin2
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert_eq!(
        view.items[0].asset.as_ref().unwrap().current_version_id,
        new_version
    );
    proc2.stop();
}

// ---------------------------------------------------------------------------
// Slow derived task runs outside database locks
// ---------------------------------------------------------------------------

#[test]
fn slow_derived_task_does_not_block_queries_or_short_commands() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    // Drain the seed outbox before enabling the artificial derived delay.
    let (proc0, _admin0) = CoreProc::start(&library, &runtime, &log);
    wait_until(Duration::from_secs(5), || {
        let db = open_db(&library);
        count(&db, "SELECT COUNT(*) FROM derived_outputs") >= 1
            && count(
                &db,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
            ) == 0
    });
    proc0.stop();

    let delay_ms = 1500u64;
    let (proc, mut admin) = CoreProc::start_env(
        &library,
        &runtime,
        &log,
        &[
            ("SHIORI_ALLOW_TEST_FAULTS", "1"),
            ("SHIORI_TEST_DERIVED_DELAY_MS", &delay_ms.to_string()),
        ],
    );
    let fw = issue_session(&mut admin, "slow-fw", CapabilityTier::FullContentWrite);
    let mut fw_client = ApiClient::connect_data(&runtime, &fw.token).unwrap();

    let replace_started = Instant::now();
    let replaced = admin
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                asset_id: seeded.asset_id.clone(),
                expected_version: seeded.version_id.clone(),
                root_id: Some(root_id),
                source: "a/upward_burst.png".to_string(),
                frame_structure: None,
                dry_run: None,
                files: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace");
    let new_version = replaced.new_version_id.clone().unwrap();

    // Give the worker time to enter its slow derived computation.
    std::thread::sleep(Duration::from_millis(250));

    let query_started = Instant::now();
    let view = fw_client
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("concurrent asset query");
    let query_elapsed = query_started.elapsed();
    assert_eq!(
        view.items[0].asset.as_ref().unwrap().current_version_id,
        new_version
    );
    assert!(
        query_elapsed < Duration::from_millis(500),
        "query took {query_elapsed:?} while derived task delayed {delay_ms}ms"
    );

    let command_started = Instant::now();
    let updated = fw_client
        .call_value(
            "assets.update_metadata",
            json!({"items":[{"asset_id": seeded.asset_id, "expected_metadata_revision": 1, "patch": {"title": "并发短命令"}}]}),
            None,
        )
        .expect("short write while derived delayed");
    let command_elapsed = command_started.elapsed();
    assert_eq!(updated["items"][0]["status"], json!("updated"));
    assert!(
        command_elapsed < Duration::from_millis(500),
        "short command took {command_elapsed:?} while derived task delayed {delay_ms}ms"
    );
    {
        let db = open_db(&library);
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM derived_outputs WHERE version_id = '{}'",
                    new_version
                )
            ),
            0,
            "derived work should still be in flight"
        );
    }

    wait_until(Duration::from_secs(6), || {
        let db = open_db(&library);
        count(
            &db,
            &format!(
                "SELECT COUNT(*) FROM derived_outputs WHERE version_id = '{}'",
                new_version
            ),
        ) == 1
    });
    let total_elapsed = replace_started.elapsed();
    assert!(
        total_elapsed >= Duration::from_millis(delay_ms - 100),
        "derived task finished too early: {total_elapsed:?}"
    );
    proc.stop();
}

// ---------------------------------------------------------------------------
// jobs.get visibility and in-process worker recovery
// ---------------------------------------------------------------------------

fn insert_job_row(
    db: &Connection,
    job_id: &str,
    owner_kind: &str,
    owner_session_id: Option<&str>,
    library_visible: bool,
) {
    let now = shiori_core::storage::time::now_rfc3339();
    let result = json!({
        "import_commit": {
            "draft_id": uuid::Uuid::new_v4().to_string(),
            "items": [],
            "success_count": 0,
            "failure_count": 0
        }
    })
    .to_string();
    db.execute(
        "INSERT INTO jobs(
            job_id, kind, status, owner_kind, owner_session_id, library_visible,
            progress_completed, progress_total, result_json, error_json, attempts,
            payload_json, created_at, started_at, finished_at, updated_at
         ) VALUES (?1, 'import_commit', 'succeeded', ?2, ?3, ?4, 1, 1, ?5, NULL, 1, '{}', ?6, ?6, ?6, ?6)",
        rusqlite::params![
            job_id,
            owner_kind,
            owner_session_id,
            if library_visible { 1i64 } else { 0i64 },
            result,
            now
        ],
    )
    .expect("insert job row");
}

#[test]
fn jobs_get_hides_other_sessions_and_returns_job_view() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let _seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let session_a = issue_session(&mut admin, "job-a", CapabilityTier::ReadOnly);
    let session_b = issue_session(&mut admin, "job-b", CapabilityTier::ReadOnly);
    let mut a_client = ApiClient::connect_data(&runtime, &session_a.token).unwrap();
    let mut b_client = ApiClient::connect_data(&runtime, &session_b.token).unwrap();

    let admin_visible = uuid::Uuid::new_v4().to_string();
    let admin_hidden = uuid::Uuid::new_v4().to_string();
    let owned_a = uuid::Uuid::new_v4().to_string();
    let owned_b = uuid::Uuid::new_v4().to_string();
    {
        let db = open_db(&library);
        insert_job_row(&db, &admin_visible, "admin", None, true);
        insert_job_row(&db, &admin_hidden, "admin", None, false);
        insert_job_row(
            &db,
            &owned_a,
            "session",
            Some(&session_a.session.session_id),
            false,
        );
        insert_job_row(
            &db,
            &owned_b,
            "session",
            Some(&session_b.session.session_id),
            false,
        );
    }

    let admin_view = admin
        .jobs_get(&shiori_api::GetJobParams {
            job_id: admin_visible.clone(),
        })
        .expect("admin sees library job");
    assert_eq!(admin_view.job_id, admin_visible);
    assert_eq!(admin_view.kind, shiori_api::JobKind::ImportCommit);
    assert_eq!(admin_view.status, shiori_api::JobStatus::Succeeded);
    assert!(admin_view.library_visible);
    assert_eq!(admin_view.owner.kind, shiori_api::JobOwnerKind::Admin);
    assert!(admin_view.owner.session_id.is_none());
    assert_eq!(admin_view.progress.completed, 1);
    assert_eq!(admin_view.progress.total, 1);
    assert!(matches!(
        admin_view.result,
        Some(shiori_api::JobResult::ImportCommit(_))
    ));
    assert!(admin_view.error.is_none());

    assert!(
        admin
            .jobs_get(&shiori_api::GetJobParams {
                job_id: admin_hidden.clone(),
            })
            .is_ok()
    );

    let a_visible = a_client
        .jobs_get(&GetJobParams {
            job_id: admin_visible.clone(),
        })
        .expect("session sees library-visible job");
    assert_eq!(a_visible.job_id, admin_visible);
    let a_own = a_client
        .jobs_get(&GetJobParams {
            job_id: owned_a.clone(),
        })
        .expect("session sees own job");
    assert_eq!(a_own.owner.kind, shiori_api::JobOwnerKind::Session);
    assert_eq!(
        a_own.owner.session_id.as_deref(),
        Some(session_a.session.session_id.as_str())
    );
    for hidden in [&admin_hidden, &owned_b] {
        let error = expect_api_error(a_client.jobs_get(&GetJobParams {
            job_id: hidden.clone(),
        }));
        assert_eq!(error.code, ErrorCode::NotFound);
        assert!(error.details.is_empty());
    }
    let b_own = b_client
        .jobs_get(&GetJobParams {
            job_id: owned_b.clone(),
        })
        .expect("B sees own job");
    assert_eq!(b_own.job_id, owned_b);
    let error = expect_api_error(b_client.jobs_get(&GetJobParams {
        job_id: owned_a.clone(),
    }));
    assert_eq!(error.code, ErrorCode::NotFound);
    let missing = expect_api_error(admin.jobs_get(&GetJobParams {
        job_id: uuid::Uuid::new_v4().to_string(),
    }));
    assert_eq!(missing.code, ErrorCode::NotFound);

    proc.stop();
}

struct TestImportRunner;

impl shiori_core::jobs::JobRunner for TestImportRunner {
    fn kind(&self) -> &'static str {
        "import_commit"
    }

    fn run(
        &self,
        state: &shiori_core::process::state::CoreState,
        job: &shiori_core::jobs::ClaimedJob,
    ) -> Result<Value, shiori_api::ApiError> {
        let now = shiori_core::storage::time::now_rfc3339();
        let fail_first = job
            .payload
            .get("fail_first")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        {
            let mut conn = state.db.lock();
            let tx = conn.transaction().expect("runner tx");
            let completed =
                shiori_core::jobs::completed_items(&tx, &job.job_id).expect("completed");
            if !completed.contains_key(&0) {
                shiori_core::jobs::mark_item_succeeded(
                    &tx,
                    &job.job_id,
                    0,
                    None,
                    &json!({"index": 0, "ok": true}),
                    &now,
                )
                .expect("mark item 0");
            }
            if fail_first && job.attempts == 1 {
                tx.commit().expect("commit partial");
                drop(conn);
                return Err(shiori_api::ApiError::new(
                    ErrorCode::Internal,
                    "transient failure",
                ));
            }
            if !completed.contains_key(&1) {
                shiori_core::jobs::mark_item_succeeded(
                    &tx,
                    &job.job_id,
                    1,
                    None,
                    &json!({"index": 1, "ok": true}),
                    &now,
                )
                .expect("mark item 1");
            }
            tx.commit().expect("commit items");
        }
        Ok(json!({
            "import_commit": {
                "draft_id": uuid::Uuid::new_v4().to_string(),
                "items": [],
                "success_count": 2,
                "failure_count": 0
            }
        }))
    }
}

#[test]
fn worker_recovers_jobs_retries_transient_failures_and_fixes_terminal_state() {
    use shiori_core::jobs::{self, JobItemInput, NewJob};
    use shiori_core::library::Library;
    use shiori_core::process::shutdown::Shutdown;
    use shiori_core::process::state::CoreState;

    let tmp = tempfile::tempdir().expect("tempdir");
    let library_dir = tmp.path().join("library");
    let (library, database) = Library::open_or_init(&library_dir).expect("open library");
    let state = Arc::new(CoreState {
        library,
        db: database,
        runtime_dir: tmp.path().join("runtime"),
        admin_token: "test-admin-token".to_string(),
        started_at: shiori_core::storage::time::now_rfc3339(),
        shutdown: Arc::new(Shutdown::default()),
        quota: Default::default(),
        data_listen: None,
        admin_listen: None,
    });
    let now = shiori_core::storage::time::now_rfc3339();
    let retry_job = uuid::Uuid::new_v4().to_string();
    let recovered_job = uuid::Uuid::new_v4().to_string();
    {
        let mut conn = state.db.lock();
        let tx = conn.transaction().expect("tx");
        jobs::insert_job(
            &tx,
            &NewJob {
                job_id: retry_job.clone(),
                kind: shiori_api::JobKind::ImportCommit,
                owner_kind: shiori_api::JobOwnerKind::Admin,
                owner_session_id: None,
                library_visible: true,
                total: 2,
                payload: json!({"fail_first": true}),
                created_at: now.clone(),
            },
            &[
                JobItemInput {
                    index: 0,
                    payload: json!({}),
                },
                JobItemInput {
                    index: 1,
                    payload: json!({}),
                },
            ],
        )
        .expect("insert retry job");
        jobs::insert_job(
            &tx,
            &NewJob {
                job_id: recovered_job.clone(),
                kind: shiori_api::JobKind::ImportCommit,
                owner_kind: shiori_api::JobOwnerKind::Admin,
                owner_session_id: None,
                library_visible: false,
                total: 2,
                payload: json!({}),
                created_at: now.clone(),
            },
            &[
                JobItemInput {
                    index: 0,
                    payload: json!({}),
                },
                JobItemInput {
                    index: 1,
                    payload: json!({}),
                },
            ],
        )
        .expect("insert recovered job");
        jobs::mark_item_succeeded(
            &tx,
            &recovered_job,
            0,
            None,
            &json!({"index": 0, "ok": true}),
            &now,
        )
        .expect("mark recovered item 0");
        tx.execute(
            "UPDATE jobs SET status = 'running', attempts = 1, started_at = ?1 WHERE job_id = ?2",
            rusqlite::params![now, recovered_job],
        )
        .expect("simulate interrupted job");
        tx.commit().expect("commit jobs");
    }

    jobs::register_runner(Arc::new(TestImportRunner));
    let handle = shiori_core::jobs::worker::spawn(state.clone()).expect("spawn worker");
    wait_until(Duration::from_secs(8), || {
        let conn = state.db.lock();
        let retry = jobs::load_job_view(&conn, &retry_job).unwrap().unwrap();
        let recovered = jobs::load_job_view(&conn, &recovered_job).unwrap().unwrap();
        retry.status == shiori_api::JobStatus::Succeeded
            && recovered.status == shiori_api::JobStatus::Succeeded
    });
    {
        let conn = state.db.lock();
        let retry = jobs::load_job_view(&conn, &retry_job).unwrap().unwrap();
        assert_eq!(retry.attempts, 2);
        assert_eq!(retry.progress.completed, 2);
        assert_eq!(retry.progress.total, 2);
        assert!(retry.started_at.is_some());
        assert!(retry.finished_at.is_some());
        assert!(retry.error.is_none());
        assert!(matches!(
            retry.result,
            Some(shiori_api::JobResult::ImportCommit(_))
        ));
        let recovered = jobs::load_job_view(&conn, &recovered_job).unwrap().unwrap();
        assert_eq!(recovered.attempts, 2);
        assert_eq!(recovered.progress.completed, 2);
        let succeeded_events: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM events WHERE event_type = 'job.updated'
                 AND json_extract(data_json, '$.job_id') = ?1
                 AND json_extract(data_json, '$.status') = 'succeeded'",
                [&retry_job],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(succeeded_events, 1);
        let event_data: String = conn
            .query_row(
                "SELECT data_json FROM events WHERE event_type = 'job.updated'
                 AND json_extract(data_json, '$.job_id') = ?1 ORDER BY seq ASC LIMIT 1",
                [&retry_job],
                |row| row.get(0),
            )
            .unwrap();
        let parsed: Value = serde_json::from_str(&event_data).unwrap();
        let keys: Vec<&String> = parsed.as_object().unwrap().keys().collect();
        assert_eq!(keys.len(), 3);
        assert!(parsed.get("job_id").is_some());
        assert!(parsed.get("status").is_some());
        assert!(parsed.get("progress").is_some());
    }
    // Terminal state is fixed: further finish attempts do nothing.
    {
        let mut conn = state.db.lock();
        let tx = conn.transaction().expect("tx");
        jobs::finish_job(
            &tx,
            &retry_job,
            Some(&json!({"import_commit": {"draft_id": "other", "items": [], "success_count": 0, "failure_count": 0}})),
            Some(&jobs::job_failed_error(&retry_job, "late_failure")),
            &shiori_core::storage::time::now_rfc3339(),
        )
        .expect("finish terminal noop");
        tx.commit().expect("commit");
        let view = jobs::load_job_view(&conn, &retry_job).unwrap().unwrap();
        assert_eq!(view.status, shiori_api::JobStatus::Succeeded);
        assert!(view.error.is_none());
    }

    let shutdown_started = Instant::now();
    state.shutdown.request();
    handle.join().expect("worker join");
    assert!(shutdown_started.elapsed() < Duration::from_secs(3));
}

// ---------------------------------------------------------------------------
// GC protects blobs referenced by other assets/versions
// ---------------------------------------------------------------------------

#[test]
fn gc_keeps_blobs_referenced_by_active_assets_and_collects_after_purge() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let first = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let second = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    assert_eq!(first.blob_sha256, second.blob_sha256);
    let third = seed_sample_asset(&library, &samples_root, SampleCode::A, &single_spec());
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);

    // Trash and expire only the first asset; the second still references the
    // shared blob, so GC must keep it.
    admin
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: first.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .unwrap();
    {
        let db = open_db(&library);
        db.execute(
            "UPDATE assets SET purge_after_epoch = 1, purge_after = '2000-01-01T00:00:00Z' WHERE asset_id = ?1",
            [&first.asset_id],
        )
        .unwrap();
    }
    let gc_one = admin
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(0),
            },
            None,
        )
        .expect("gc one");
    assert_eq!(gc_one.removed_blobs, 0);
    assert!(gc_one.removed_blob_hashes.is_empty());
    assert!(blob_path(&library, &first.blob_sha256).exists());
    let first_get = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: first.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert_eq!(
        first_get.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    let second_get = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: second.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert!(second_get.items[0].ok);

    // Trash, expire and purge the second asset; now the shared blob is free.
    admin
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: second.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .unwrap();
    {
        let db = open_db(&library);
        db.execute(
            "UPDATE assets SET purge_after_epoch = 1, purge_after = '2000-01-01T00:00:00Z' WHERE asset_id = ?1",
            [&second.asset_id],
        )
        .unwrap();
    }
    // Also give the third asset two versions sharing one blob, then trash and
    // purge it: the blob must be removed once its last reference is gone.
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let v2 = admin
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                asset_id: third.asset_id.clone(),
                expected_version: third.version_id.clone(),
                root_id: Some(root_id),
                source: "a/upward_burst.png".to_string(),
                frame_structure: None,
                dry_run: None,
                files: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("same blob version");
    assert_eq!(v2.version.as_ref().unwrap().version_number, 2);
    admin
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: third.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .unwrap();
    {
        let db = open_db(&library);
        db.execute(
            "UPDATE assets SET purge_after_epoch = 1, purge_after = '2000-01-01T00:00:00Z' WHERE asset_id = ?1",
            [&third.asset_id],
        )
        .unwrap();
    }
    let gc_all = admin
        .admin_maintenance_gc(
            &GcParams {
                min_age_seconds: Some(0),
            },
            None,
        )
        .expect("gc all");
    assert_eq!(gc_all.removed_blobs, 2);
    assert!(!blob_path(&library, &first.blob_sha256).exists());
    assert!(!blob_path(&library, &third.blob_sha256).exists());
    let mut hashes = gc_all.removed_blob_hashes.clone();
    hashes.sort();
    let mut expected = vec![first.blob_sha256.clone(), third.blob_sha256.clone()];
    expected.sort();
    assert_eq!(hashes, expected);
    proc.stop();
}

// ---------------------------------------------------------------------------
// v1 library migrates forward to schema v2 preserving existing data
// ---------------------------------------------------------------------------

#[test]
fn v1_library_migrates_to_v2_preserving_sessions_events_and_settings() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    fs::create_dir_all(&library).unwrap();
    let library_id = uuid::Uuid::new_v4().to_string();
    let session_id = uuid::Uuid::new_v4().to_string();
    let secret = "0123456789abcdef".repeat(4);
    let token = format!("shiori_{session_id}_{secret}");
    let token_hash = shiori_core::process::auth::sha256_hex(&token);
    let now = shiori_core::storage::time::now_rfc3339();
    let expires_epoch = shiori_core::storage::time::now_epoch() + 3600;
    let expires_at = shiori_core::storage::time::format_epoch(expires_epoch);
    {
        let conn = Connection::open(library.join("catalog.db")).expect("v1 catalog");
        conn.execute_batch(
            r#"
            CREATE TABLE schema_migrations (
                version INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );
            INSERT INTO schema_migrations(version, applied_at) VALUES (1, '2026-12-17T00:00:00Z');
            CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            INSERT INTO settings(key, value) VALUES ('derived_paused', 'true');
            INSERT INTO settings(key, value) VALUES ('index_generation', '7');
            CREATE TABLE sessions (
                session_id TEXT PRIMARY KEY,
                token_sha256 TEXT NOT NULL UNIQUE,
                principal_kind TEXT NOT NULL CHECK (principal_kind IN ('ai', 'human')),
                principal_id TEXT NOT NULL,
                principal_display_name TEXT,
                adapter TEXT NOT NULL,
                client_name TEXT,
                tier TEXT NOT NULL CHECK (tier IN ('read_only', 'metadata_write', 'full_content_write')),
                scope_library_id TEXT NOT NULL,
                created_at TEXT NOT NULL,
                expires_at TEXT NOT NULL,
                expires_epoch INTEGER NOT NULL,
                last_used_at TEXT,
                revoked_at TEXT,
                quota_json TEXT NOT NULL DEFAULT '{}'
            );
            CREATE TABLE audit_events (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                at TEXT NOT NULL,
                principal_kind TEXT,
                principal_id TEXT,
                session_id TEXT,
                adapter TEXT,
                request_id TEXT,
                command TEXT NOT NULL,
                resource TEXT,
                result TEXT NOT NULL,
                error_code TEXT,
                detail_json TEXT NOT NULL DEFAULT '{}'
            );
            CREATE TABLE events (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                event_type TEXT NOT NULL,
                at TEXT NOT NULL,
                data_json TEXT NOT NULL DEFAULT '{}'
            );
            CREATE TABLE idempotency (
                principal TEXT NOT NULL,
                method TEXT NOT NULL,
                idempotency_key TEXT NOT NULL,
                params_hash TEXT NOT NULL,
                result_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                expires_epoch INTEGER NOT NULL,
                PRIMARY KEY (principal, method, idempotency_key)
            );
            CREATE TABLE outbox (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                created_at TEXT NOT NULL,
                attempts INTEGER NOT NULL DEFAULT 0,
                acknowledged_at TEXT
            );
            "#,
        )
        .expect("create v1 schema");
        conn.execute(
            "INSERT INTO sessions(
                session_id, token_sha256, principal_kind, principal_id, principal_display_name,
                adapter, client_name, tier, scope_library_id, created_at, expires_at,
                expires_epoch, last_used_at, revoked_at, quota_json
             ) VALUES (?1, ?2, 'ai', 'legacy-agent', 'Legacy', 'mcp', NULL, 'read_only', ?3,
                       ?4, ?5, ?6, NULL, NULL, '{}')",
            rusqlite::params![
                session_id,
                token_hash,
                library_id,
                now,
                expires_at,
                expires_epoch
            ],
        )
        .expect("insert legacy session");
        conn.execute(
            "INSERT INTO events(event_type, at, data_json) VALUES ('session.changed', ?1, ?2)",
            rusqlite::params![
                now,
                json!({"session_id": session_id, "status": "active", "tier": "read_only"})
                    .to_string()
            ],
        )
        .expect("insert legacy event");
    }
    fs::write(
        library.join("library.json"),
        serde_json::to_vec_pretty(&json!({
            "library_id": library_id,
            "schema_version": 1,
            "created_at": now,
        }))
        .unwrap(),
    )
    .unwrap();

    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let info = admin.server_info().expect("server info after migration");
    assert_eq!(info.library_schema_version, 23);
    assert_eq!(info.library_id, library_id);
    assert_eq!(info.index_generation, 7);
    assert!(info.derived_paused);
    assert_eq!(info.event_seq, Some(1));

    // A pre-migration backup with catalog.db + library.json exists and opens.
    let backups_root = library.join("backups");
    let backup_dirs: Vec<PathBuf> = fs::read_dir(&backups_root)
        .expect("backups dir")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    assert_eq!(backup_dirs.len(), 1, "one migration backup expected");
    let backup_dir = &backup_dirs[0];
    assert!(
        backup_dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("migration-v1-to-v23-")
    );
    let backup_meta: Value = serde_json::from_slice(
        &fs::read(backup_dir.join("library.json")).expect("backup library.json"),
    )
    .unwrap();
    assert_eq!(backup_meta["schema_version"], json!(1));
    let backup_db =
        Connection::open(backup_dir.join("catalog.db")).expect("open backup catalog.db");
    let backup_version: i64 = backup_db
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(backup_version, 1);
    let backup_sessions: i64 = backup_db
        .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
        .unwrap();
    assert_eq!(backup_sessions, 1);

    let meta: Value =
        serde_json::from_slice(&fs::read(library.join("library.json")).unwrap()).unwrap();
    assert_eq!(meta["schema_version"], json!(23));

    let mut data_client = ApiClient::connect_data(&runtime, &token).expect("connect legacy token");
    let who = data_client.session_info().expect("legacy session info");
    assert_eq!(who.session.unwrap().session_id, session_id);
    let events = admin
        .events_read(&EventsReadParams {
            after_seq: Some(0),
            limit: Some(10),
        })
        .expect("legacy events");
    assert_eq!(events.events.len(), 1);
    assert_eq!(events.events[0].event_type, "session.changed");

    {
        let db = open_db(&library);
        let assets_table: String = db
            .query_row(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'assets'",
                [],
                |row| row.get(0),
            )
            .expect("assets table exists");
        assert_eq!(assets_table, "assets");
        let schema_version: i64 = db
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(schema_version, 23);
    }
    proc.stop();

    // Restarting an already-current library must not create another backup.
    let (proc2, mut admin2) = CoreProc::start(&library, &runtime, &log);
    assert_eq!(
        admin2
            .server_info()
            .expect("server info")
            .library_schema_version,
        23
    );
    let backup_count = fs::read_dir(&backups_root)
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .count();
    assert_eq!(backup_count, 1);
    proc2.stop();
}

#[test]
fn failed_migration_rolls_back_all_pending_steps_and_keeps_v1_library() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    fs::create_dir_all(&library).unwrap();
    let library_id = uuid::Uuid::new_v4().to_string();
    let now = shiori_core::storage::time::now_rfc3339();
    {
        let conn = Connection::open(library.join("catalog.db")).expect("v1 catalog");
        conn.execute_batch(
            r#"
            CREATE TABLE schema_migrations (
                version INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );
            INSERT INTO schema_migrations(version, applied_at) VALUES (1, '2026-12-17T00:00:00Z');
            CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            INSERT INTO settings(key, value) VALUES ('derived_paused', 'false');
            INSERT INTO settings(key, value) VALUES ('index_generation', '0');
            -- A v1 catalog already carrying manifest_json makes V3's ALTER fail
            -- after V2 has already run, exercising rollback across steps.
            CREATE TABLE derived_outputs (
                cache_key TEXT PRIMARY KEY,
                output_kind TEXT NOT NULL,
                asset_id TEXT,
                version_id TEXT,
                processor_id TEXT NOT NULL,
                processor_version TEXT NOT NULL,
                relative_path TEXT NOT NULL,
                content_sha256 TEXT NOT NULL,
                generated_at TEXT NOT NULL,
                manifest_json TEXT
            );
            "#,
        )
        .expect("create v1 schema with conflicting derived_outputs");
    }
    fs::write(
        library.join("library.json"),
        serde_json::to_vec_pretty(&json!({
            "library_id": library_id,
            "schema_version": 1,
            "created_at": now,
        }))
        .unwrap(),
    )
    .unwrap();

    let mut proc = CoreProc::spawn_env(&library, &runtime, &log, &[]);
    let status = proc
        .wait_exit(Duration::from_secs(8))
        .expect("core exits on migration failure");
    assert!(!status.success(), "migration failure must abort startup");

    {
        let db = open_db(&library);
        let schema_version: i64 = db
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(schema_version, 1, "schema_migrations must remain at v1");
        assert_eq!(count(&db, "SELECT COUNT(*) FROM schema_migrations"), 1);
        for table in [
            "assets",
            "asset_versions",
            "version_file_refs",
            "blobs",
            "import_drafts",
            "draft_previews",
            "controlled_terms",
            "search_documents",
        ] {
            let present: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    [table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(present, 0, "table {table} must not survive rollback");
        }
        let derived_columns: Vec<String> = {
            let mut statement = db
                .prepare("SELECT name FROM pragma_table_info('derived_outputs')")
                .unwrap();
            statement
                .query_map([], |row| row.get(0))
                .unwrap()
                .collect::<rusqlite::Result<Vec<String>>>()
                .unwrap()
        };
        assert!(derived_columns.iter().any(|name| name == "manifest_json"));
        assert_eq!(derived_columns.len(), 10);
    }
    let meta: Value =
        serde_json::from_slice(&fs::read(library.join("library.json")).unwrap()).unwrap();
    assert_eq!(meta["schema_version"], json!(1));
    assert_eq!(meta["library_id"], json!(library_id));

    let backups_root = library.join("backups");
    let backup_dirs: Vec<PathBuf> = fs::read_dir(&backups_root)
        .expect("backups dir")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    assert_eq!(
        backup_dirs.len(),
        1,
        "pre-migration backup must be retained"
    );
    assert!(
        backup_dirs[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("migration-v1-to-v23-")
    );
    let backup_db =
        Connection::open(backup_dirs[0].join("catalog.db")).expect("open backup catalog.db");
    let backup_version: i64 = backup_db
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(backup_version, 1);
}

#[test]
fn fresh_library_does_not_create_migration_backup() {
    let (_tmp, library, runtime, log, _samples_root) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    assert_eq!(
        admin
            .server_info()
            .expect("fresh library info")
            .library_schema_version,
        23
    );
    proc.stop();
    assert!(
        !library.join("backups").exists(),
        "fresh libraries must not create migration backups"
    );
}

#[test]
fn worker_retention_purge_auto_gc_and_open_draft_cleanup() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let purged_asset = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let kept_asset = seed_sample_asset(&library, &samples_root, SampleCode::A, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);

    wait_until(Duration::from_secs(5), || {
        let db = open_db(&library);
        count(
            &db,
            "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
        ) == 0
    });

    // Create an expired open draft with a rendered preview file.
    let plan = admin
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
        .expect("plan open draft");
    let draft_id = plan.draft_id.clone();
    let draft_preview = plan.items[0].draft.as_ref().unwrap().draft_previews[0]
        .preview_id
        .clone();
    let draft_preview_path: PathBuf = {
        let db = open_db(&library);
        let relative: String = db
            .query_row(
                "SELECT relative_path FROM draft_previews WHERE preview_id = ?1",
                [&draft_preview],
                |row| row.get(0),
            )
            .unwrap();
        library.join(relative)
    };
    assert!(draft_preview_path.exists());
    {
        let db = open_db(&library);
        db.execute(
            "UPDATE import_drafts SET expires_epoch = 1, expires_at = '2000-01-01T00:00:00Z'
             WHERE draft_id = ?1",
            [&draft_id],
        )
        .unwrap();
    }

    let tmp_residue = library.join("tmp").join("expired-retention.tmp");
    fs::write(&tmp_residue, b"expired").unwrap();

    // Trash both assets; only one has an elapsed retention window.
    admin
        .assets_trash(
            &shiori_api::LifecycleBatchParams {
                approval_id: None,
                dry_run: None,
                items: vec![
                    shiori_api::LifecycleItemRequest {
                        asset_id: purged_asset.asset_id.clone(),
                        expected_version: None,
                        placement: None,
                    },
                    shiori_api::LifecycleItemRequest {
                        asset_id: kept_asset.asset_id.clone(),
                        expected_version: None,
                        placement: None,
                    },
                ],
            },
            None,
        )
        .expect("trash assets");
    {
        let db = open_db(&library);
        db.execute(
            "UPDATE assets SET purge_after_epoch = 1, purge_after = '2000-01-01T00:00:00Z'
             WHERE asset_id = ?1",
            [&purged_asset.asset_id],
        )
        .unwrap();
    }

    wait_until(Duration::from_secs(10), || {
        let db = open_db(&library);
        !blob_path(&library, &purged_asset.blob_sha256).exists()
            && !tmp_residue.exists()
            && !draft_preview_path.exists()
            && count(&db, "SELECT COUNT(*) FROM import_drafts") == 0
            && count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM blobs WHERE sha256 = '{}'",
                    purged_asset.blob_sha256
                ),
            ) == 0
    });

    let purged_get = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: purged_asset.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert_eq!(
        purged_get.items[0].error.as_ref().unwrap().code,
        ErrorCode::NotFound
    );
    {
        let db = open_db(&library);
        let data_json: String = db
            .query_row(
                "SELECT data_json FROM events WHERE event_type = 'asset.purged'
                 ORDER BY seq DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let data: Value = serde_json::from_str(&data_json).unwrap();
        assert_eq!(data["asset_id"], json!(purged_asset.asset_id));
        assert_eq!(data["actor"]["principal_kind"], json!("system"));
        assert!(data["actor"]["principal_id"].is_string());
        assert!(data.get("token").is_none());
    }
    assert!(!blob_path(&library, &purged_asset.blob_sha256).exists());
    assert!(!tmp_residue.exists());
    assert!(!draft_preview_path.exists());
    let kept_get = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: kept_asset.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .unwrap();
    assert!(kept_get.items[0].ok);
    assert!(
        blob_path(&library, &kept_asset.blob_sha256).exists(),
        "retained trashed asset blob must not be collected"
    );
    {
        let db = open_db(&library);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM import_drafts"), 0);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM draft_previews"), 0);
    }
    proc.stop();
}

#[test]
fn session_quota_rate_batch_and_content_limits() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);

    let issue_with_quota = |admin: &mut ApiClient,
                            subject: &str,
                            tier: CapabilityTier,
                            quota: SessionQuota|
     -> IssueSessionResult {
        let params = shiori_api::IssueSessionParams {
            principal: shiori_api::PrincipalRef {
                kind: PrincipalKind::Ai,
                id: subject.to_string(),
                display_name: None,
            },
            adapter: "mcp".to_string(),
            client_name: None,
            tier: Some(tier),
            scope: None,
            ttl_seconds: Some(3600),
            quota: Some(quota),
        };
        admin
            .admin_session_issue(&params)
            .expect("issue quota session")
    };

    // Per-minute request quota, retryable details, admin bypass and isolation.
    let minute = issue_with_quota(
        &mut admin,
        "quota-minute",
        CapabilityTier::ReadOnly,
        SessionQuota {
            max_requests_per_minute: Some(1),
            ..SessionQuota::default()
        },
    );
    let mut minute_client = ApiClient::connect_data(&runtime, &minute.token).unwrap();
    minute_client.server_info().expect("first request allowed");
    let limited = expect_api_error(minute_client.server_info());
    assert_eq!(limited.code, ErrorCode::RateLimited);
    assert!(limited.retryable);
    assert_eq!(
        limited.details.get("limit").and_then(Value::as_str),
        Some("max_requests_per_minute")
    );
    let retry_after = limited
        .details
        .get("retry_after_ms")
        .and_then(Value::as_u64)
        .expect("retry_after_ms");
    assert!(retry_after > 0 && retry_after <= 60_000);
    // Admin channel is not subject to session quotas.
    admin.server_info().expect("admin unaffected 1");
    admin.server_info().expect("admin unaffected 2");
    // Another session has independent counters.
    let other = issue_with_quota(
        &mut admin,
        "quota-other",
        CapabilityTier::ReadOnly,
        SessionQuota::default(),
    );
    let mut other_client = ApiClient::connect_data(&runtime, &other.token).unwrap();
    other_client.server_info().expect("other session allowed");
    other_client.server_info().expect("other session unlimited");

    // Requests rejected by capability checks do not consume quota.
    let denied_session = issue_with_quota(
        &mut admin,
        "quota-denied",
        CapabilityTier::ReadOnly,
        SessionQuota {
            max_requests_per_minute: Some(1),
            ..SessionQuota::default()
        },
    );
    let mut denied_client = ApiClient::connect_data(&runtime, &denied_session.token).unwrap();
    let denied = expect_api_error(denied_client.call_value(
        "assets.trash",
        json!({"items":[{"asset_id": seeded.asset_id}]}),
        None,
    ));
    assert_eq!(denied.code, ErrorCode::CapabilityRequired);
    denied_client
        .server_info()
        .expect("denied request must not count");
    let limited_after_denied = expect_api_error(denied_client.server_info());
    assert_eq!(limited_after_denied.code, ErrorCode::RateLimited);

    // Per-day request quota.
    let daily = issue_with_quota(
        &mut admin,
        "quota-day",
        CapabilityTier::ReadOnly,
        SessionQuota {
            max_requests_per_day: Some(1),
            ..SessionQuota::default()
        },
    );
    let mut daily_client = ApiClient::connect_data(&runtime, &daily.token).unwrap();
    daily_client.server_info().expect("first daily request");
    let daily_limited = expect_api_error(daily_client.server_info());
    assert_eq!(daily_limited.code, ErrorCode::RateLimited);
    assert_eq!(
        daily_limited.details.get("limit").and_then(Value::as_str),
        Some("max_requests_per_day")
    );
    assert!(
        daily_limited
            .details
            .get("retry_after_ms")
            .and_then(Value::as_u64)
            .is_some_and(|value| value > 0)
    );

    // Batch size quota covers all batch entry points.
    let batch = issue_with_quota(
        &mut admin,
        "quota-batch",
        CapabilityTier::FullContentWrite,
        SessionQuota {
            max_batch_size: Some(1),
            ..SessionQuota::default()
        },
    );
    let mut batch_client = ApiClient::connect_data(&runtime, &batch.token).unwrap();
    let two_asset_get = expect_api_error(batch_client.assets_get(&AssetsGetParams {
        items: vec![
            AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            },
            AssetGetRequest {
                asset_id: uuid::Uuid::new_v4().to_string(),
                version_id: None,
            },
        ],
        include_suggestions: None,
    }));
    assert_eq!(two_asset_get.code, ErrorCode::RateLimited);
    assert_eq!(
        two_asset_get.details.get("limit").and_then(Value::as_str),
        Some("max_batch_size")
    );
    assert_eq!(
        two_asset_get
            .details
            .get("retry_after_ms")
            .and_then(Value::as_u64),
        Some(0)
    );
    batch_client
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("single-item batch allowed");
    let two_metadata = expect_api_error(batch_client.call_value(
        "assets.update_metadata",
        json!({"items":[
            {"asset_id": seeded.asset_id, "expected_metadata_revision": 1, "patch": {"title": "a"}},
            {"asset_id": seeded.asset_id, "expected_metadata_revision": 1, "patch": {"title": "b"}}
        ]}),
        None,
    ));
    assert_eq!(two_metadata.code, ErrorCode::RateLimited);
    let two_trash = expect_api_error(batch_client.call_value(
        "assets.trash",
        json!({"items":[{"asset_id": "a"},{"asset_id": "b"}]}),
        None,
    ));
    assert_eq!(two_trash.code, ErrorCode::RateLimited);
    let two_restore = expect_api_error(batch_client.call_value(
        "assets.restore",
        json!({"items":[{"asset_id": "a"},{"asset_id": "b"}]}),
        None,
    ));
    assert_eq!(two_restore.code, ErrorCode::RateLimited);
    let two_plan = expect_api_error(batch_client.call_value(
        "assets.import.plan",
        json!({"root_id":"missing","manifest":{"items":[{"source":"a"},{"source":"b"}]}}),
        None,
    ));
    assert_eq!(two_plan.code, ErrorCode::RateLimited);

    // Content read byte quota rejects default/large requests but permits an
    // explicit read within the quota.
    let content = issue_with_quota(
        &mut admin,
        "quota-content",
        CapabilityTier::ReadOnly,
        SessionQuota {
            max_content_bytes: Some(1),
            ..SessionQuota::default()
        },
    );
    let mut content_client = ApiClient::connect_data(&runtime, &content.token).unwrap();
    let default_read = expect_api_error(content_client.call_value(
        "content.read",
        json!({"asset_id": seeded.asset_id}),
        None,
    ));
    assert_eq!(default_read.code, ErrorCode::RateLimited);
    assert_eq!(
        default_read.details.get("limit").and_then(Value::as_str),
        Some("max_content_bytes")
    );
    let large_read = expect_api_error(content_client.call_value(
        "content.read",
        json!({"asset_id": seeded.asset_id, "max_bytes": 10}),
        None,
    ));
    assert_eq!(large_read.code, ErrorCode::RateLimited);
    let one_byte = content_client
        .content_read(&ContentReadParams {
            ordinal: None,
            asset_id: seeded.asset_id.clone(),
            version_id: None,
            file_role: None,
            offset: None,
            max_bytes: Some(1),
        })
        .expect("max_bytes within quota");
    assert_eq!(one_byte.bytes_returned, 1);
    assert!(one_byte.truncated);
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(one_byte.data_base64)
        .unwrap();
    assert_eq!(decoded.len(), 1);

    // Non-rate errors stay non-retryable.
    let not_found = expect_api_error(admin.content_read(&ContentReadParams {
        ordinal: None,
        asset_id: uuid::Uuid::new_v4().to_string(),
        version_id: None,
        file_role: None,
        offset: None,
        max_bytes: None,
    }));
    assert_eq!(not_found.code, ErrorCode::NotFound);
    assert!(!not_found.retryable);

    proc.stop();
}

#[test]
fn quota_rejections_do_not_consume_request_rate_counters() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);

    let issue_with_quota = |admin: &mut ApiClient, subject: &str, quota: SessionQuota| {
        admin
            .admin_session_issue(&shiori_api::IssueSessionParams {
                principal: PrincipalRef {
                    kind: PrincipalKind::Ai,
                    id: subject.to_string(),
                    display_name: None,
                },
                adapter: "mcp".to_string(),
                client_name: None,
                tier: Some(CapabilityTier::ReadOnly),
                scope: None,
                ttl_seconds: Some(3600),
                quota: Some(quota),
            })
            .expect("issue quota session")
    };

    // A batch rejected by max_batch_size must not consume the request rate.
    let batch = issue_with_quota(
        &mut admin,
        "quota-batch-rate",
        SessionQuota {
            max_requests_per_minute: Some(1),
            max_batch_size: Some(1),
            ..SessionQuota::default()
        },
    );
    let mut batch_client = ApiClient::connect_data(&runtime, &batch.token).unwrap();
    let batch_rejected = expect_api_error(batch_client.assets_get(&AssetsGetParams {
        items: vec![
            AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            },
            AssetGetRequest {
                asset_id: uuid::Uuid::new_v4().to_string(),
                version_id: None,
            },
        ],
        include_suggestions: None,
    }));
    assert_eq!(batch_rejected.code, ErrorCode::RateLimited);
    assert_eq!(
        batch_rejected.details.get("limit").and_then(Value::as_str),
        Some("max_batch_size")
    );
    batch_client
        .server_info()
        .expect("batch rejection must not consume request quota");
    let limited_after_batch = expect_api_error(batch_client.server_info());
    assert_eq!(limited_after_batch.code, ErrorCode::RateLimited);
    assert_eq!(
        limited_after_batch
            .details
            .get("limit")
            .and_then(Value::as_str),
        Some("max_requests_per_minute")
    );

    // A content read rejected by max_content_bytes must not consume the rate.
    let content = issue_with_quota(
        &mut admin,
        "quota-content-rate",
        SessionQuota {
            max_requests_per_minute: Some(1),
            max_content_bytes: Some(1),
            ..SessionQuota::default()
        },
    );
    let mut content_client = ApiClient::connect_data(&runtime, &content.token).unwrap();
    let content_rejected = expect_api_error(content_client.call_value(
        "content.read",
        json!({"asset_id": seeded.asset_id}),
        None,
    ));
    assert_eq!(content_rejected.code, ErrorCode::RateLimited);
    assert_eq!(
        content_rejected
            .details
            .get("limit")
            .and_then(Value::as_str),
        Some("max_content_bytes")
    );
    content_client
        .server_info()
        .expect("content rejection must not consume request quota");
    let limited_after_content = expect_api_error(content_client.server_info());
    assert_eq!(limited_after_content.code, ErrorCode::RateLimited);
    assert_eq!(
        limited_after_content
            .details
            .get("limit")
            .and_then(Value::as_str),
        Some("max_requests_per_minute")
    );

    // Admin stays exempt from session quotas.
    admin.server_info().expect("admin unaffected");
    proc.stop();
}

#[test]
fn committed_draft_survives_expiry_cleanup_and_job_recovers() {
    use shiori_api::Channel;
    use shiori_core::library::Library;
    use shiori_core::process::dispatch;
    use shiori_core::process::shutdown::Shutdown;
    use shiori_core::process::state::CoreState;

    let tmp = tempfile::tempdir().expect("tempdir");
    let library_dir = tmp.path().join("library");
    let runtime_dir = tmp.path().join("runtime");
    let samples_root = tmp.path().join("samples");
    samples::write_sample_tree(&samples_root).expect("write samples");
    let root_id = test_support::seed_import_root(&library_dir, &samples_root, Some("samples"))
        .expect("seed root");
    let (library, database) = Library::open_or_init(&library_dir).expect("open library");
    let state = Arc::new(CoreState {
        library,
        db: database,
        runtime_dir,
        admin_token: "a".repeat(64),
        started_at: shiori_core::storage::time::now_rfc3339(),
        shutdown: Arc::new(Shutdown::default()),
        quota: Default::default(),
        data_listen: None,
        admin_listen: None,
    });
    let admin_call = |method: &str, params: Value| -> Value {
        let line = serde_json::to_vec(&json!({
            "protocol_version": "1",
            "id": "req",
            "method": method,
            "params": params,
            "token": state.admin_token,
        }))
        .unwrap();
        let response = dispatch::handle_line(&state, Channel::Admin, &line).response;
        assert!(
            response.ok,
            "admin call {method} failed: {:?}",
            response.error
        );
        response.result.unwrap_or(Value::Null)
    };

    let plan = admin_call(
        "assets.import.plan",
        json!({
            "root_id": root_id,
            "manifest": {"items": [samples::sample_manifest_item(SampleCode::D)]}
        }),
    );
    let draft_id = plan["draft_id"].as_str().unwrap().to_string();
    let commit = admin_call("assets.import.commit", json!({"draft_id": draft_id}));
    let job_id = commit["job_id"].as_str().unwrap().to_string();
    assert_eq!(commit["status"], json!("queued"));

    // Seed a committed-draft preview row/file to verify maintenance removes
    // draft previews along with the committed draft after the job finishes.
    let draft_probe_relative = "derived/previews/committed-draft-probe.png";
    let draft_probe_path = library_dir.join(draft_probe_relative);
    fs::create_dir_all(draft_probe_path.parent().unwrap()).unwrap();
    fs::write(&draft_probe_path, b"draft preview probe").unwrap();
    {
        let db = open_db(&library_dir);
        db.execute(
            "INSERT INTO draft_previews(
                preview_id, draft_id, item_index, manifest_json, relative_path,
                content_sha256, generated_at
             ) VALUES (?1, ?2, 99, '{}', ?3, ?4, ?5)",
            rusqlite::params![
                "dpv_committed_cleanup_probe",
                draft_id,
                draft_probe_relative,
                "0".repeat(64),
                shiori_core::storage::time::now_rfc3339(),
            ],
        )
        .unwrap();
    }

    // Expire the committed draft, then run maintenance cleanup and GC.
    {
        let db = open_db(&library_dir);
        db.execute(
            "UPDATE import_drafts SET expires_epoch = 1, expires_at = '2000-01-01T00:00:00Z'
             WHERE draft_id = ?1",
            [&draft_id],
        )
        .unwrap();
    }
    admin_call("admin.maintenance.gc", json!({}));
    {
        let db = open_db(&library_dir);
        let status: String = db
            .query_row(
                "SELECT status FROM import_drafts WHERE draft_id = ?1",
                [&draft_id],
                |row| row.get(0),
            )
            .expect("committed draft must survive cleanup");
        assert_eq!(status, "committed");
        let job_status: String = db
            .query_row(
                "SELECT status FROM jobs WHERE job_id = ?1",
                [&job_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(job_status, "queued");
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM draft_previews WHERE draft_id = '{}'",
                    draft_id
                )
            ),
            1,
            "committed draft previews must survive while its job is pending"
        );
    }
    assert!(
        draft_probe_path.exists(),
        "committed draft preview file must survive while its job is pending"
    );

    // Start the worker; the recovered job completes from the retained plan.
    shiori_core::import::register_default_runner();
    let handle = shiori_core::jobs::worker::spawn(state.clone()).expect("spawn worker");
    wait_until(Duration::from_secs(10), || {
        let db = open_db(&library_dir);
        let job_status: String = db
            .query_row(
                "SELECT status FROM jobs WHERE job_id = ?1",
                [&job_id],
                |row| row.get(0),
            )
            .unwrap();
        matches!(job_status.as_str(), "succeeded" | "partial" | "failed")
    });
    {
        let db = open_db(&library_dir);
        let job_status: String = db
            .query_row(
                "SELECT status FROM jobs WHERE job_id = ?1",
                [&job_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(job_status, "succeeded");
        assert_eq!(count(&db, "SELECT COUNT(*) FROM assets"), 1);
    }
    let status_after_terminal = admin_call("admin.maintenance.gc", json!({}));
    assert!(status_after_terminal.is_object());
    {
        let db = open_db(&library_dir);
        let asset_id: String = db
            .query_row("SELECT asset_id FROM assets LIMIT 1", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count(&db, "SELECT COUNT(*) FROM assets"), 1);
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM import_drafts WHERE draft_id = '{}'",
                    draft_id
                )
            ),
            0,
            "committed draft must be cleaned after its job reaches terminal state"
        );
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM draft_previews WHERE draft_id = '{}'",
                    draft_id
                )
            ),
            0,
            "draft preview rows must be cleaned with the committed draft"
        );
        assert!(
            count(
                &db,
                "SELECT COUNT(*) FROM audit_events WHERE command = 'assets.import.commit'"
            ) >= 1
        );
        assert!(
            count(
                &db,
                "SELECT COUNT(*) FROM events WHERE event_type = 'asset.created'"
            ) >= 1
        );
        let fetched = admin_call("assets.get", json!({"items": [{"asset_id": asset_id}]}));
        assert_eq!(fetched["items"][0]["ok"], json!(true));
    }
    assert!(
        !draft_probe_path.exists(),
        "committed draft preview file must be deleted after job completion cleanup"
    );
    state.shutdown.request();
    let _ = handle.join();
}

#[test]
fn replace_content_generates_default_preview_while_old_version_stays_readable() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let root_id = test_support::seed_import_root(&library, &samples_root, Some("samples"))
        .expect("seed root");
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    wait_until(Duration::from_secs(5), || {
        let db = open_db(&library);
        count(
            &db,
            &format!(
                "SELECT COUNT(*) FROM derived_outputs
                 WHERE version_id = '{}' AND output_kind = 'preview'",
                seeded.version_id
            ),
        ) == 1
            && count(
                &db,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
            ) == 0
    });
    let (old_preview_id, old_preview_path): (String, PathBuf) = {
        let db = open_db(&library);
        let manifest_json: String = db
            .query_row(
                "SELECT manifest_json FROM derived_outputs
                 WHERE version_id = ?1 AND output_kind = 'preview'",
                [&seeded.version_id],
                |row| row.get(0),
            )
            .unwrap();
        let manifest: Value = serde_json::from_str(&manifest_json).unwrap();
        let relative: String = db
            .query_row(
                "SELECT relative_path FROM derived_outputs
                 WHERE version_id = ?1 AND output_kind = 'preview'",
                [&seeded.version_id],
                |row| row.get(0),
            )
            .unwrap();
        (
            manifest["preview_id"].as_str().unwrap().to_string(),
            library.join(relative),
        )
    };
    assert!(old_preview_path.exists());

    let replaced = admin
        .assets_replace_content(
            &shiori_api::ReplaceContentParams {
                asset_id: seeded.asset_id.clone(),
                expected_version: seeded.version_id.clone(),
                root_id: Some(root_id),
                source: "a/upward_burst.png".to_string(),
                frame_structure: None,
                dry_run: None,
                files: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace content");
    let new_version = replaced.new_version_id.clone().expect("new version");
    wait_until(Duration::from_secs(5), || {
        let db = open_db(&library);
        count(
            &db,
            &format!(
                "SELECT COUNT(*) FROM derived_outputs
                 WHERE version_id = '{new_version}' AND output_kind = 'preview'"
            ),
        ) == 1
            && count(
                &db,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
            ) == 0
    });
    let (new_preview_id, new_preview_path, new_content_sha): (String, PathBuf, String) = {
        let db = open_db(&library);
        let manifest_json: String = db
            .query_row(
                "SELECT manifest_json FROM derived_outputs
                 WHERE version_id = ?1 AND output_kind = 'preview'",
                [&new_version],
                |row| row.get(0),
            )
            .unwrap();
        let manifest: Value = serde_json::from_str(&manifest_json).unwrap();
        let relative: String = db
            .query_row(
                "SELECT relative_path FROM derived_outputs
                 WHERE version_id = ?1 AND output_kind = 'preview'",
                [&new_version],
                |row| row.get(0),
            )
            .unwrap();
        let content_sha: String = db
            .query_row(
                "SELECT content_sha256 FROM derived_outputs
                 WHERE version_id = ?1 AND output_kind = 'preview'",
                [&new_version],
                |row| row.get(0),
            )
            .unwrap();
        (
            manifest["preview_id"].as_str().unwrap().to_string(),
            library.join(relative),
            content_sha,
        )
    };
    assert_ne!(new_preview_id, old_preview_id);
    assert!(new_preview_path.exists());
    assert!(!new_content_sha.is_empty());
    assert!(old_preview_path.exists());

    let new_manifest = admin
        .previews_get(&PreviewsGetParams {
            asset_id: seeded.asset_id.clone(),
            version_id: Some(new_version.clone()),
            kind: PreviewKind::Frame,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("new preview manifest");
    assert_eq!(new_manifest.preview_id, new_preview_id);
    let new_read = admin
        .previews_read(&PreviewReadParams {
            preview_id: new_preview_id,
            max_size: None,
        })
        .expect("new preview readable");
    assert_eq!(new_read.preview.version_id, new_version);
    let old_read = admin
        .previews_read(&PreviewReadParams {
            preview_id: old_preview_id,
            max_size: None,
        })
        .expect("old preview still readable");
    assert_eq!(old_read.preview.version_id, seeded.version_id);
    proc.stop();
}

#[test]
fn import_root_rejects_ancestors_and_startup_rejects_overlapping_runtime() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    let parent = fs::canonicalize(library.parent().unwrap()).unwrap();
    let ancestor = expect_api_error(admin.admin_import_root_add(
        &AddImportRootParams {
            path: parent.to_string_lossy().into_owned(),
            label: Some("parent".to_string()),
        },
        None,
    ));
    assert_eq!(ancestor.code, ErrorCode::InvalidRequest);
    assert_eq!(
        ancestor.details.get("field").and_then(Value::as_str),
        Some("path")
    );
    assert_eq!(
        ancestor.details.get("reason").and_then(Value::as_str),
        Some("path_not_allowed")
    );

    // Legal sibling and nested subdirectories still work.
    let nested = samples_root.join("nested");
    fs::create_dir_all(&nested).unwrap();
    let added_sibling = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: samples_root.to_string_lossy().into_owned(),
                label: Some("samples".to_string()),
            },
            Some("samples-root-key"),
        )
        .expect("sibling root");
    let added_nested = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: nested.to_string_lossy().into_owned(),
                label: Some("nested".to_string()),
            },
            None,
        )
        .expect("nested root");
    assert_ne!(added_sibling.root.root_id, added_nested.root.root_id);

    // Same key/params replay works even after the directory is removed.
    let replay_root = prepare_replay_root(parent.as_path());
    let replay_key = "replay-root-key";
    let added = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: replay_root.to_string_lossy().into_owned(),
                label: Some("replay".to_string()),
            },
            Some(replay_key),
        )
        .expect("add replay root");
    fs::remove_dir_all(&replay_root).unwrap();
    let replayed = admin
        .admin_import_root_add(
            &AddImportRootParams {
                path: replay_root.to_string_lossy().into_owned(),
                label: Some("replay".to_string()),
            },
            Some(replay_key),
        )
        .expect("replay deleted root");
    assert_eq!(replayed, added);
    let different = expect_api_error(admin.admin_import_root_add(
        &AddImportRootParams {
            path: replay_root.to_string_lossy().into_owned(),
            label: Some("other".to_string()),
        },
        Some(replay_key),
    ));
    assert_eq!(different.code, ErrorCode::Conflict);
    assert_eq!(
        different.details.get("reason").and_then(Value::as_str),
        Some("idempotency_key_reused_with_different_params")
    );

    #[cfg(unix)]
    {
        let link = samples_root.join("link_to_library.bin");
        std::os::unix::fs::symlink(library.join("catalog.db"), &link).unwrap();
        let plan = admin
            .call_value(
                "assets.import.plan",
                json!({
                    "root_id": added_sibling.root.root_id,
                    "manifest": {
                        "items": [{
                            "source": "link_to_library.bin",
                            "frame_structure": {"mode": "single"}
                        }]
                    }
                }),
                None,
            )
            .expect("plan symlink source");
        assert_eq!(plan["items"][0]["ok"], json!(false));
        assert_eq!(plan["items"][0]["error"]["code"], json!("out_of_scope"));
        assert_eq!(
            plan["items"][0]["error"]["details"]["reason"],
            json!("source_outside_root")
        );
        fs::remove_file(link).unwrap();
    }
    proc.stop();

    // Runtime inside the library directory must fail startup before writing.
    let tmp2 = tempfile::tempdir().expect("tempdir");
    let library2 = tmp2.path().join("library");
    let runtime2 = library2.join("runtime");
    let log2 = tmp2.path().join("core.log");
    let mut proc2 = CoreProc::spawn_env(&library2, &runtime2, &log2, &[]);
    let status = proc2
        .wait_exit(Duration::from_secs(5))
        .expect("overlapping runtime must fail");
    assert!(!status.success());
    assert!(!library2.exists());
    assert!(!runtime2.exists());
    let log_text = fs::read_to_string(&log2).unwrap_or_default();
    assert!(
        log_text.contains("must not overlap"),
        "expected overlap error, got: {log_text}"
    );
}

fn prepare_replay_root(parent: &Path) -> PathBuf {
    let path = parent.join(format!("replay-root-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn schema_v6_file_refs_migrate_to_v7_with_ordinals_and_backup() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    {
        let db = open_db(&library);
        let row: (String, String, String, String, i64, Option<String>) = db
            .query_row(
                "SELECT role, name, mime, blob_sha256, size_bytes, technical_facts_json
                 FROM version_file_refs WHERE version_id = ?1",
                [&seeded.version_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                    ))
                },
            )
            .expect("existing file ref");
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE version_file_refs;
             CREATE TABLE version_file_refs (
                 version_id TEXT NOT NULL REFERENCES asset_versions(version_id) ON DELETE CASCADE,
                 role TEXT NOT NULL,
                 ordinal INTEGER NOT NULL DEFAULT 0,
                 name TEXT NOT NULL,
                 mime TEXT NOT NULL,
                 blob_sha256 TEXT NOT NULL,
                 size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
                 technical_facts_json TEXT,
                 PRIMARY KEY (version_id, role)
             );
             CREATE INDEX idx_file_refs_blob ON version_file_refs(blob_sha256);",
        )
        .expect("recreate v6 file refs");
        db.execute(
            "INSERT INTO version_file_refs(
                version_id, role, ordinal, name, mime, blob_sha256, size_bytes, technical_facts_json
             ) VALUES (?1, ?2, 0, ?3, ?4, ?5, ?6, ?7),
                      (?1, 'attachment', 1, 'extra.png', ?4, ?5, ?6, ?7)",
            rusqlite::params![seeded.version_id, row.0, row.1, row.2, row.3, row.4, row.5,],
        )
        .expect("insert v6 file refs");
        db.execute("ALTER TABLE search_documents DROP COLUMN ocr_json", [])
            .expect("drop v10 ocr_json");
        db.execute("ALTER TABLE search_documents DROP COLUMN semantic_json", [])
            .expect("drop v9 semantic_json");
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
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
             DELETE FROM settings WHERE key = 'access_generation';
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
             ALTER TABLE search_documents DROP COLUMN content_json;
             DELETE FROM settings WHERE key = 'search_documents_reconcile';
",
        )
        .expect("drop v12 schema additions");
        db.execute_batch(
            "DELETE FROM analysis_policies WHERE task_kind = 'transcription';
             DROP TABLE IF EXISTS transfer_receipts;
             DROP TABLE IF EXISTS conflict_decisions;
             DELETE FROM settings WHERE key = 'event_stream_epoch';
             DELETE FROM schema_migrations WHERE version IN (7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23)",
        )
        .expect("downgrade schema marker");
    }
    let meta_path = library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(6);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();

    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    assert_eq!(
        admin
            .server_info()
            .expect("server info")
            .library_schema_version,
        23
    );
    let backups: Vec<PathBuf> = fs::read_dir(library.join("backups"))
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
            .starts_with("migration-v6-to-v23-")
    );

    let asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets.get")
        .items[0]
        .asset
        .clone()
        .unwrap();
    assert_eq!(asset.version.file_refs.len(), 2);
    assert_eq!(
        asset.version.file_refs[0].role,
        shiori_api::FileRole::Primary
    );
    assert_eq!(asset.version.file_refs[0].ordinal, 0);
    assert_eq!(
        asset.version.file_refs[1].role,
        shiori_api::FileRole::Attachment
    );
    assert_eq!(asset.version.file_refs[1].ordinal, 0);
    assert_eq!(asset.version.file_refs[1].name, "extra.png");
    let content = admin
        .content_read(&ContentReadParams {
            asset_id: seeded.asset_id,
            version_id: None,
            file_role: Some(shiori_api::FileRole::Attachment),
            ordinal: Some(0),
            offset: None,
            max_bytes: None,
        })
        .expect("migrated attachment read");
    assert_eq!(content.name, "extra.png");
    proc.stop();
}

fn downgrade_library_to_v9(library: &Path) {
    {
        let db = open_db(library);
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DELETE FROM analysis_policies WHERE task_kind IN ('ocr', 'transcription');
             CREATE TABLE analysis_policies_v9 (
                 task_kind TEXT PRIMARY KEY
                     CHECK (task_kind IN ('semantic_analysis', 'text_embedding', 'visual_embedding')),
                 enabled INTEGER NOT NULL,
                 trigger TEXT NOT NULL CHECK (trigger IN ('auto', 'manual', 'scheduled')),
                 windows_json TEXT,
                 provider_id TEXT,
                 outbound_authorized INTEGER NOT NULL DEFAULT 0,
                 updated_at TEXT NOT NULL
             );
             INSERT INTO analysis_policies_v9
             SELECT task_kind, enabled, trigger, windows_json, provider_id,
                    outbound_authorized, updated_at
             FROM analysis_policies;
             DROP TABLE analysis_policies;
             ALTER TABLE analysis_policies_v9 RENAME TO analysis_policies;

             CREATE TABLE analysis_units_v9 (
                 unit_id INTEGER PRIMARY KEY AUTOINCREMENT,
                 task_kind TEXT NOT NULL
                     CHECK (task_kind IN ('semantic_analysis', 'text_embedding', 'visual_embedding')),
                 asset_id TEXT NOT NULL,
                 version_id TEXT NOT NULL,
                 frame_key TEXT NOT NULL DEFAULT '',
                 input_digest TEXT NOT NULL,
                 trigger TEXT NOT NULL CHECK (trigger IN ('auto', 'manual', 'scheduled')),
                 status TEXT NOT NULL
                     CHECK (status IN ('queued', 'running', 'succeeded', 'failed', 'unknown', 'skipped')),
                 wait_reason TEXT,
                 attempts INTEGER NOT NULL DEFAULT 0,
                 error_json TEXT,
                 provider_id TEXT,
                 model TEXT,
                 model_version TEXT,
                 job_id TEXT,
                 created_at TEXT NOT NULL,
                 updated_at TEXT NOT NULL,
                 started_at TEXT,
                 finished_at TEXT
             );
             INSERT INTO analysis_units_v9
             SELECT unit_id, task_kind, asset_id, version_id, frame_key, input_digest,
                    trigger, status, wait_reason, attempts, error_json,
                    provider_id, model, model_version, job_id,
                    created_at, updated_at, started_at, finished_at
             FROM analysis_units;
             DROP TABLE analysis_units;
             ALTER TABLE analysis_units_v9 RENAME TO analysis_units;
             CREATE INDEX idx_analysis_units_status ON analysis_units(status, wait_reason);
             CREATE INDEX idx_analysis_units_asset ON analysis_units(asset_id, version_id);
             CREATE INDEX idx_analysis_units_job ON analysis_units(job_id);
             CREATE INDEX idx_analysis_units_target ON analysis_units(task_kind, asset_id, version_id, frame_key, unit_id);
             CREATE UNIQUE INDEX idx_analysis_units_active_target
                 ON analysis_units(
                     task_kind, asset_id, version_id, frame_key, input_digest,
                     COALESCE(provider_id, ''), COALESCE(model, ''), COALESCE(model_version, '')
                 )
                 WHERE status IN ('queued', 'running');
             CREATE UNIQUE INDEX idx_analysis_units_queued_scope
                 ON analysis_units(task_kind, asset_id, version_id, frame_key)
                 WHERE status = 'queued';

             CREATE TABLE analysis_results_v9 (
                 task_kind TEXT NOT NULL CHECK (task_kind IN ('semantic_analysis')),
                 asset_id TEXT NOT NULL,
                 version_id TEXT NOT NULL,
                 frame_key TEXT NOT NULL DEFAULT '',
                 input_digest TEXT NOT NULL,
                 provider_id TEXT NOT NULL,
                 model TEXT NOT NULL,
                 model_version TEXT NOT NULL,
                 result_json TEXT NOT NULL,
                 created_at TEXT NOT NULL,
                 PRIMARY KEY (
                     task_kind, asset_id, version_id, frame_key,
                     input_digest, provider_id, model, model_version
                 )
             );
             INSERT INTO analysis_results_v9
             SELECT task_kind, asset_id, version_id, frame_key, input_digest,
                    provider_id, model, model_version, result_json, created_at
             FROM analysis_results;
             DROP TABLE analysis_results;
             ALTER TABLE analysis_results_v9 RENAME TO analysis_results;
             CREATE INDEX idx_analysis_results_version ON analysis_results(asset_id, version_id);
             CREATE INDEX idx_analysis_results_digest ON analysis_results(asset_id, version_id, input_digest);

             ALTER TABLE search_documents DROP COLUMN ocr_json;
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

             INSERT OR REPLACE INTO settings(key, value) VALUES ('search_documents_reconcile', 'false');
             DROP TABLE IF EXISTS analysis_index_heads;
             DROP INDEX IF EXISTS idx_analysis_units_active_target;
             DROP INDEX IF EXISTS idx_analysis_units_queued_scope;
             ALTER TABLE analysis_providers DROP COLUMN deployment;
             ALTER TABLE analysis_providers DROP COLUMN local_capabilities_json;
             ALTER TABLE analysis_providers DROP COLUMN shared_image_text_space;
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
             DELETE FROM schema_migrations WHERE version IN (10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23);",
        )
        .expect("downgrade schema to v9");
    }
    let meta_path = library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(9);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();
}

#[test]
fn schema_v9_ocr_policies_migrate_to_v10_preserving_rows_and_backup() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    {
        let db = open_db(&library);
        db.execute(
            "UPDATE analysis_policies
             SET enabled = 1, trigger = 'auto', provider_id = 'legacy-provider',
                 outbound_authorized = 1
             WHERE task_kind = 'text_embedding'",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_units(
                task_kind, asset_id, version_id, frame_key, input_digest, trigger,
                status, attempts, provider_id, model, model_version,
                created_at, updated_at, started_at, finished_at
             ) VALUES ('semantic_analysis', ?1, ?2, '', 'legacy-digest', 'manual',
                       'succeeded', 1, 'legacy-provider', 'legacy-model', '1',
                       '2026-12-17T10:00:00Z', '2026-12-17T10:00:01Z',
                       '2026-12-17T10:00:00Z', '2026-12-17T10:00:01Z')",
            rusqlite::params![seeded.asset_id, seeded.version_id],
        )
        .unwrap();
        db.execute(
            "INSERT INTO analysis_results(
                task_kind, asset_id, version_id, frame_key, input_digest,
                provider_id, model, model_version, result_json, created_at
             ) VALUES ('semantic_analysis', ?1, ?2, '', 'legacy-digest',
                       'legacy-provider', 'legacy-model', '1', '{\"summary\":\"legacy\"}',
                       '2026-12-17T10:00:01Z')",
            rusqlite::params![seeded.asset_id, seeded.version_id],
        )
        .unwrap();
    }
    downgrade_library_to_v9(&library);

    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    assert_eq!(
        admin
            .server_info()
            .expect("server info")
            .library_schema_version,
        23
    );
    let backups: Vec<PathBuf> = fs::read_dir(library.join("backups"))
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
        backup_name.starts_with("migration-v9-to-v23-"),
        "unexpected backup name {backup_name}"
    );
    let backup_meta: Value = serde_json::from_slice(
        &fs::read(backups[0].join("library.json")).expect("backup library.json"),
    )
    .unwrap();
    assert_eq!(backup_meta["schema_version"], json!(9));
    {
        let backup_db = Connection::open(backups[0].join("catalog.db")).expect("backup db");
        let version: i64 = backup_db
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(version, 9);
        let ocr_policies: i64 = backup_db
            .query_row(
                "SELECT COUNT(*) FROM analysis_policies WHERE task_kind = 'ocr'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(ocr_policies, 0);
        let backup_has_ocr_json: i64 = backup_db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('search_documents') WHERE name = 'ocr_json'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(backup_has_ocr_json, 0);
    }
    let meta: Value =
        serde_json::from_slice(&fs::read(library.join("library.json")).unwrap()).unwrap();
    assert_eq!(meta["schema_version"], json!(23));

    let db = open_db(&library);
    let schema_version: i64 = db
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(schema_version, 23);
    let ocr_policy: (i64, String, i64) = db
        .query_row(
            "SELECT enabled, trigger, outbound_authorized
             FROM analysis_policies WHERE task_kind = 'ocr'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(ocr_policy, (0, "manual".to_string(), 0));
    let legacy_policy: (i64, String, Option<String>, i64) = db
        .query_row(
            "SELECT enabled, trigger, provider_id, outbound_authorized
             FROM analysis_policies WHERE task_kind = 'text_embedding'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        legacy_policy,
        (
            1,
            "auto".to_string(),
            Some("legacy-provider".to_string()),
            1
        )
    );
    let legacy_unit_status: String = db
        .query_row(
            "SELECT status FROM analysis_units
             WHERE task_kind = 'semantic_analysis' AND input_digest = 'legacy-digest'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(legacy_unit_status, "succeeded");
    let legacy_result: String = db
        .query_row(
            "SELECT result_json FROM analysis_results
             WHERE task_kind = 'semantic_analysis' AND input_digest = 'legacy-digest'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(legacy_result.contains("legacy"));
    let has_ocr_json: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('search_documents') WHERE name = 'ocr_json'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(has_ocr_json, 1);

    let ocr_policy_view = admin
        .analysis_policy_get(&shiori_api::GetAnalysisPolicyParams {
            task_kind: shiori_api::TaskKind::Ocr,
        })
        .expect("ocr policy after migration");
    assert_eq!(ocr_policy_view.task_kind, shiori_api::TaskKind::Ocr);
    assert!(!ocr_policy_view.enabled);
    assert_eq!(ocr_policy_view.trigger, shiori_api::AnalysisTrigger::Manual);
    let updated = admin
        .analysis_policy_set(
            &shiori_api::AnalysisPolicy {
                task_kind: shiori_api::TaskKind::Ocr,
                enabled: false,
                trigger: shiori_api::AnalysisTrigger::Manual,
                windows: None,
                provider_id: None,
                outbound_authorized: false,
            },
            None,
        )
        .expect("ocr policy set after v10 check rebuild");
    assert_eq!(updated.task_kind, shiori_api::TaskKind::Ocr);
    proc.stop();
}

#[test]
fn failed_schema_v9_to_v10_migration_rolls_back_and_keeps_backup() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    {
        let db = open_db(&library);
        db.execute(
            "INSERT INTO analysis_results(
                task_kind, asset_id, version_id, frame_key, input_digest,
                provider_id, model, model_version, result_json, created_at
             ) VALUES ('semantic_analysis', ?1, ?2, '', 'legacy-digest',
                       'legacy-provider', 'legacy-model', '1', '{\"summary\":\"legacy\"}',
                       '2026-12-17T10:00:01Z')",
            rusqlite::params![seeded.asset_id, seeded.version_id],
        )
        .unwrap();
    }
    downgrade_library_to_v9(&library);
    {
        let db = open_db(&library);
        db.execute_batch("CREATE TABLE analysis_policies_v10 (placeholder TEXT);")
            .expect("force v10 migration conflict");
    }

    let mut proc = CoreProc::spawn_env(&library, &runtime, &log, &[]);
    let status = proc
        .wait_exit(Duration::from_secs(8))
        .expect("core exits on migration failure");
    assert!(
        !status.success(),
        "v10 migration failure must abort startup"
    );

    let db = open_db(&library);
    let schema_version: i64 = db
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(schema_version, 9, "schema_migrations must remain at v9");
    let ocr_policies: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM analysis_policies WHERE task_kind = 'ocr'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(ocr_policies, 0);
    let has_ocr_json: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('search_documents') WHERE name = 'ocr_json'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(has_ocr_json, 0);
    let legacy_result: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM analysis_results
             WHERE task_kind = 'semantic_analysis' AND input_digest = 'legacy-digest'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(legacy_result, 1);
    let backup_dirs: Vec<PathBuf> = fs::read_dir(library.join("backups"))
        .expect("backups")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    assert_eq!(backup_dirs.len(), 1);
    assert!(
        backup_dirs[0]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("migration-v9-to-v23-")
    );
    let backup_db =
        Connection::open(backup_dirs[0].join("catalog.db")).expect("open backup catalog.db");
    let backup_version: i64 = backup_db
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(backup_version, 9);
    let meta: Value =
        serde_json::from_slice(&fs::read(library.join("library.json")).unwrap()).unwrap();
    assert_eq!(meta["schema_version"], json!(9));
}

#[test]
fn schema_v9_to_v10_migration_marks_search_rebuild_before_worker_runs() {
    let (_tmp, library, _runtime, _log, samples_root) = make_workspace();
    seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    downgrade_library_to_v9(&library);
    {
        let mut db = open_db(&library);
        let version = shiori_core::storage::db::migrate(&mut db).expect("apply v10 migration");
        assert_eq!(version, 23);
        let reconcile: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'search_documents_reconcile'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(reconcile, "true");
        let ocr_default: (i64, String, i64) = db
            .query_row(
                "SELECT enabled, trigger, outbound_authorized
                 FROM analysis_policies WHERE task_kind = 'ocr'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(ocr_default, (0, "manual".to_string(), 0));
        let has_ocr_json: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('search_documents') WHERE name = 'ocr_json'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(has_ocr_json, 1);
    }
}

#[test]
fn schema_v13_migrates_to_v15_with_backup_preserved_rows_and_idempotent_restart() {
    let (_tmp, library, runtime, log, samples_root) = make_workspace();
    let seeded = seed_sample_asset(&library, &samples_root, SampleCode::D, &single_spec());
    let asset_count_before = {
        let db = open_db(&library);
        count(&db, "SELECT COUNT(*) FROM assets")
    };
    {
        let db = open_db(&library);
        db.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS approvals;
             DROP TABLE IF EXISTS asset_derivations;
             DROP TABLE IF EXISTS export_delivery_items;
             DROP TABLE IF EXISTS export_deliveries;
             DROP TABLE IF EXISTS session_output_roots;
             DROP TABLE IF EXISTS output_roots;
             DELETE FROM settings WHERE key = 'approval_policy';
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
             DELETE FROM schema_migrations WHERE version IN (14, 15, 16, 17, 18, 19, 20, 21, 22, 23);",
        )
        .expect("downgrade to schema v13");
    }
    let meta_path = library.join("library.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path).unwrap()).unwrap();
    meta["schema_version"] = json!(13);
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta).unwrap()).unwrap();

    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    assert_eq!(
        admin
            .server_info()
            .expect("server info")
            .library_schema_version,
        23
    );
    let backups: Vec<PathBuf> = fs::read_dir(library.join("backups"))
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
            .starts_with("migration-v13-to-v23-")
    );
    let backup_meta: Value = serde_json::from_slice(
        &fs::read(backups[0].join("library.json")).expect("backup library.json"),
    )
    .unwrap();
    assert_eq!(backup_meta["schema_version"], json!(13));
    {
        let backup_db = Connection::open(backups[0].join("catalog.db")).expect("backup db");
        let version: i64 = backup_db
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(version, 13);
        let has_approvals: i64 = backup_db
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'approvals'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(has_approvals, 0);
    }
    let asset = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: seeded.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("assets.get")
        .items[0]
        .asset
        .clone()
        .expect("asset preserved");
    assert_eq!(asset.current_version_id, seeded.version_id);
    {
        let db = open_db(&library);
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM assets"),
            asset_count_before
        );
        for table in [
            "output_roots",
            "session_output_roots",
            "export_deliveries",
            "export_delivery_items",
            "asset_derivations",
            "approvals",
        ] {
            let present: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    [table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(present, 1, "table {table} must exist after v14 migration");
        }
        let policy: String = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'approval_policy'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            policy,
            "{\"bulk_delete_threshold\":10,\"approval_ttl_seconds\":3600,\"restricted_field_approval\":true,\"max_pending_per_session\":20}"
        );
    }
    let meta: Value =
        serde_json::from_slice(&fs::read(library.join("library.json")).unwrap()).unwrap();
    assert_eq!(meta["schema_version"], json!(23));
    proc.stop();

    // Restarting an already current library does not create another backup.
    let (proc, mut admin) = CoreProc::start(&library, &runtime, &log);
    assert_eq!(
        admin
            .server_info()
            .expect("server info")
            .library_schema_version,
        23
    );
    let backup_count = fs::read_dir(library.join("backups"))
        .expect("backups")
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .count();
    assert_eq!(backup_count, 1);
    proc.stop();
}
