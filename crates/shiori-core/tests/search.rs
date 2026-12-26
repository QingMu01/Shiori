use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::{
    AddImportRootParams, ApiClient, ApiError, AssetClass, AssetGetRequest, AssetsGetParams,
    CapabilityTier, ClientError, ErrorCode, FacetsListParams, FileRole, FrameOrder, FrameSpec,
    FrameStructureMode, FrameStructureSpec, GetJobParams, GridSpec, ImportCommitParams,
    ImportManifest, ImportManifestItem, ImportPlanParams, IssueSessionParams, IssueSessionResult,
    JobResult, JobStatus, MetadataFields, MetadataPatch, PreviewBackground, PreviewKind,
    PrincipalKind, PrincipalRef, Rect, ReplaceContentParams, SearchFilters, SearchParams,
    SearchPreviewRequest, SequenceSpec, Size, TrashParams, UpdateMetadataItem,
    UpdateMetadataParams,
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

    fn start(library: &Path, runtime: &Path, log: &Path) -> (Self, ApiClient) {
        let mut proc = Self::spawn_env(library, runtime, log, &[]);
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
    manifest_path: PathBuf,
}

fn make_workspace() -> Workspace {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let samples_root = tmp.path().join("samples");
    samples::write_sample_tree(&samples_root).expect("write samples");
    let manifest_path = tmp.path().join("manifest.json");
    fs::write(
        &manifest_path,
        serde_json::to_vec(&json!({
            "items": [
                sample_manifest_json(SampleCode::A),
                sample_manifest_json(SampleCode::B),
                sample_manifest_json(SampleCode::C),
                sample_manifest_json(SampleCode::D),
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    Workspace {
        _tmp: tmp,
        library,
        runtime,
        log,
        samples_root,
        manifest_path,
    }
}

fn sample_manifest_json(code: SampleCode) -> Value {
    let mut item = json!({
        "source": code.relative_path(),
        "metadata": samples::sample_metadata(code),
        "frame_structure": samples::sample_frame_structure(code),
    });
    // Ensure field ordering/shape matches the DTO.
    let _ = &mut item;
    item
}

fn open_db(library: &Path) -> Connection {
    Connection::open(library.join("catalog.db")).expect("open catalog")
}

fn count(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |row| row.get(0))
        .expect("count query")
}

fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    loop {
        if condition() {
            return;
        }
        if Instant::now() >= deadline {
            panic!("condition not met before timeout");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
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

#[derive(Clone, Debug)]
struct ImportedAsset {
    asset_id: String,
    version_id: String,
}

fn import_manifest(
    admin: &mut ApiClient,
    root_id: &str,
    manifest: ImportManifest,
) -> (String, Vec<ImportedAsset>) {
    let plan = admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id.to_string()),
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
    let job_id = commit.job_id.clone();
    let job = wait_job(admin, &job_id);
    assert_eq!(job.status, JobStatus::Succeeded, "job failed: {job:?}");
    let JobResult::ImportCommit(result) = job.result.expect("job result") else {
        panic!("expected import_commit job result");
    };
    let assets = result
        .items
        .iter()
        .map(|item| ImportedAsset {
            asset_id: item.asset_id.clone().expect("asset id"),
            version_id: item.version_id.clone().expect("version id"),
        })
        .collect();
    (job_id, assets)
}

fn import_samples(
    admin: &mut ApiClient,
    workspace: &Workspace,
) -> HashMap<SampleCode, ImportedAsset> {
    let root_id = add_root(admin, &workspace.samples_root);
    let manifest_bytes = fs::read(&workspace.manifest_path).expect("read manifest");
    let manifest: ImportManifest = serde_json::from_slice(&manifest_bytes).expect("manifest");
    let (_job, assets) = import_manifest(admin, &root_id, manifest);
    SampleCode::ALL
        .iter()
        .zip(assets)
        .map(|(code, asset)| (*code, asset))
        .collect()
}

fn wait_index_ready(library: &Path, expected_docs: i64) {
    wait_until(Duration::from_secs(10), || {
        let db = open_db(library);
        count(
            &db,
            "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
        ) == 0
            && count(&db, "SELECT COUNT(*) FROM search_documents") == expected_docs
    });
}

fn wait_search_coverage(client: &mut ApiClient, expected_active: u64) {
    wait_until(Duration::from_secs(10), || {
        match client.assets_search(&SearchParams::default()) {
            Ok(result) => {
                result.retrieval.coverage.total_active == expected_active
                    && result.retrieval.coverage.lexical_indexed == expected_active
                    && result
                        .items
                        .iter()
                        .all(|item| item.processing.search_index == name_ready())
            }
            Err(_) => false,
        }
    });
}

fn name_ready() -> shiori_api::ProcessingState {
    shiori_api::ProcessingState::Ready
}

fn target_filters() -> SearchFilters {
    SearchFilters {
        transparent: Some(true),
        cell_size: Some(Size {
            width: 64,
            height: 64,
        }),
        playback_frame_count: Some(7),
        fps: Some(12.0),
        loop_play: Some(false),
        ..SearchFilters::default()
    }
}

fn search(
    client: &mut ApiClient,
    query: Option<&str>,
    filters: SearchFilters,
    limit: Option<u32>,
    cursor: Option<String>,
    preview: Option<SearchPreviewRequest>,
) -> Result<shiori_api::SearchResult, ClientError> {
    client.assets_search(&SearchParams {
        query: query.map(str::to_string),
        filters,
        limit,
        cursor,
        preview,
        result_level: None,
    })
}

fn search_ids(result: &shiori_api::SearchResult) -> Vec<String> {
    result
        .items
        .iter()
        .map(|item| item.asset_id.clone())
        .collect()
}

#[test]
fn search_target_scenario_interpretation_pagination_and_validation() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_samples(&mut admin, &workspace);
    wait_index_ready(&workspace.library, 4);
    let session = issue_session(&mut admin, "search-ro", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");

    let filters = target_filters();
    let result = search(
        &mut data,
        Some("向上爆发"),
        filters.clone(),
        None,
        None,
        None,
    )
    .expect("target search");
    assert_eq!(result.items.len(), 1, "only A should match: {result:?}");
    let card = &result.items[0];
    let a = assets.get(&SampleCode::A).unwrap();
    assert_eq!(card.asset_id, a.asset_id);
    assert_eq!(card.version_id, a.version_id);
    assert_eq!(card.asset_class, AssetClass::FrameSequence);
    assert_eq!(card.title.as_deref(), Some("向上爆发"));
    assert_eq!(card.tags, vec!["向上爆发", "灰白", "爆发"]);
    assert_eq!(card.facts.source_width, 256);
    assert_eq!(card.facts.source_height, 128);
    assert_eq!(card.facts.cell_width, Some(64));
    assert_eq!(card.facts.cell_height, Some(64));
    assert_eq!(card.facts.frame_structure_mode, FrameStructureMode::Grid);
    assert_eq!(card.facts.slot_count, 8);
    assert_eq!(card.facts.empty_slot_count, 1);
    assert_eq!(card.facts.playback_frame_count, Some(7));
    assert_eq!(card.facts.fps, Some(12.0));
    assert_eq!(card.facts.loop_play, Some(false));
    assert!(card.facts.has_alpha_channel);
    assert_eq!(card.facts.transparent_pixel_count, 30402);
    assert!(!card.facts.is_fully_opaque);
    assert_eq!(card.matched_sequence.as_deref(), Some("default"));
    assert!(card.preview_ref.is_none());
    assert!(card.inline_preview.is_none());
    assert!(
        card.reasons
            .iter()
            .any(|r| r.kind == shiori_api::HitReasonKind::Lexical
                && r.field == "title"
                && !r.detail.is_empty())
    );
    for field in [
        "transparent",
        "cell_size",
        "playback_frame_count",
        "fps",
        "loop",
    ] {
        assert!(
            card.reasons
                .iter()
                .any(|r| r.kind == shiori_api::HitReasonKind::Filter
                    && r.field == field
                    && !r.detail.is_empty()),
            "missing filter reason for {field}: {:?}",
            card.reasons
        );
    }
    assert_eq!(
        card.processing.search_index,
        shiori_api::ProcessingState::Ready
    );
    assert_eq!(card.processing.previews, shiori_api::ProcessingState::Ready);
    assert!(!card.processing.derived_paused);

    assert_eq!(result.interpretation.raw_query.as_deref(), Some("向上爆发"));
    assert_eq!(result.interpretation.terms, vec!["向上爆发"]);
    assert_eq!(result.interpretation.explicit_filters, filters);
    assert_eq!(result.interpretation.effective_filters, filters);
    assert_eq!(
        result.retrieval.modes_used,
        vec![shiori_api::RetrievalMode::Lexical]
    );
    assert_eq!(result.retrieval.coverage.total_active, 4);
    assert_eq!(result.retrieval.coverage.lexical_indexed, 4);
    assert_eq!(result.retrieval.coverage.text_vector_indexed, 0);
    assert_eq!(result.retrieval.coverage.visual_vector_indexed, 0);
    assert!(!result.retrieval.notes.is_empty());
    assert!(result.index_generation >= 1);
    assert!(!result.has_more);
    assert!(result.next_cursor.is_none());
    assert!(!result.truncated);
    assert!(result.truncation_reasons.is_empty());
    assert!(result.suggestions.is_empty());

    // No-query structured search sorts by asset_id ascending and paginates stably.
    let structured_filters = SearchFilters {
        asset_class: Some(AssetClass::FrameSequence),
        ..SearchFilters::default()
    };
    let all = search(
        &mut data,
        None,
        structured_filters.clone(),
        Some(10),
        None,
        None,
    )
    .expect("structured search");
    assert_eq!(all.items.len(), 3);
    let mut expected_ids: Vec<String> = [SampleCode::A, SampleCode::B, SampleCode::C]
        .iter()
        .map(|code| assets.get(code).unwrap().asset_id.clone())
        .collect();
    expected_ids.sort();
    assert_eq!(search_ids(&all), expected_ids);
    assert!(all.interpretation.raw_query.is_none());
    assert!(all.interpretation.terms.is_empty());
    assert!(all.retrieval.modes_used.is_empty());

    let mut collected = Vec::new();
    let mut cursor = None;
    let mut pages = 0;
    loop {
        let page = search(
            &mut data,
            None,
            structured_filters.clone(),
            Some(1),
            cursor.clone(),
            None,
        )
        .expect("page");
        pages += 1;
        if page.has_more {
            assert!(page.truncated);
            assert!(
                page.truncation_reasons
                    .iter()
                    .any(|reason| reason == "page_limit")
            );
            assert!(page.next_cursor.is_some());
        }
        collected.extend(search_ids(&page));
        if !page.has_more {
            assert!(page.next_cursor.is_none());
            break;
        }
        cursor = page.next_cursor;
        assert!(pages < 5);
    }
    assert_eq!(collected.len(), 3);
    assert_eq!(collected, expected_ids);

    // Invalid cursor and parameter validation.
    let bad_cursor = search(
        &mut data,
        None,
        structured_filters.clone(),
        Some(1),
        Some("not-a-cursor".to_string()),
        None,
    );
    let error = expect_api_error(bad_cursor);
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("invalid_cursor")
    );

    let first_page = search(
        &mut data,
        None,
        structured_filters.clone(),
        Some(1),
        None,
        None,
    )
    .expect("first page");
    let cursor_value = first_page.next_cursor.expect("cursor");
    let cross_query = search(
        &mut data,
        Some("向上爆发"),
        structured_filters.clone(),
        Some(1),
        Some(cursor_value.clone()),
        None,
    );
    let error = expect_api_error(cross_query);
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("invalid_cursor")
    );
    let cross_limit = search(
        &mut data,
        None,
        structured_filters,
        Some(2),
        Some(cursor_value),
        None,
    );
    let error = expect_api_error(cross_limit);
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("invalid_cursor")
    );

    let error = expect_api_error(data.call_value(
        "assets.search",
        json!({ "filters": { "transparency": true } }),
        None,
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.get("field").and_then(Value::as_str),
        Some("transparency")
    );
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("unknown_field")
    );

    for limit in [0u32, 51] {
        let error = expect_api_error(search(
            &mut data,
            None,
            SearchFilters::default(),
            Some(limit),
            None,
            None,
        ));
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(
            error.details.get("field").and_then(Value::as_str),
            Some("limit")
        );
    }

    let error = expect_api_error(search(
        &mut data,
        None,
        SearchFilters::default(),
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::Frame,
            background: None,
            inline: None,
            columns: None,
            max_size: None,
        }),
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    let error = expect_api_error(search(
        &mut data,
        None,
        SearchFilters::default(),
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::Filmstrip,
            background: None,
            inline: None,
            columns: Some(4),
            max_size: None,
        }),
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.get("field").and_then(Value::as_str),
        Some("columns")
    );
    let error = expect_api_error(search(
        &mut data,
        None,
        SearchFilters::default(),
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::ContactSheet,
            background: None,
            inline: None,
            columns: Some(17),
            max_size: None,
        }),
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.get("field").and_then(Value::as_str),
        Some("columns")
    );

    proc.stop();
}

#[test]
fn hard_filters_matrix_unknown_facts_and_missing_fields() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_samples(&mut admin, &workspace);
    wait_index_ready(&workspace.library, 4);
    let root_id = admin
        .admin_import_root_list()
        .expect("roots")
        .roots
        .first()
        .expect("root")
        .root_id
        .clone();
    let session = issue_session(&mut admin, "matrix-ro", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");

    let ids = |codes: &[SampleCode], map: &HashMap<SampleCode, ImportedAsset>| -> Vec<String> {
        let mut output: Vec<String> = codes
            .iter()
            .map(|code| map.get(code).unwrap().asset_id.clone())
            .collect();
        output.sort();
        output
    };

    let check = |client: &mut ApiClient, filters: SearchFilters, expected: Vec<String>| {
        let result = search(client, None, filters, Some(50), None, None).expect("filter search");
        let mut actual = search_ids(&result);
        actual.sort();
        assert_eq!(actual, expected);
    };

    check(
        &mut data,
        SearchFilters {
            asset_class: Some(AssetClass::StaticImage),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::D], &assets),
    );
    check(
        &mut data,
        SearchFilters {
            asset_class: Some(AssetClass::FrameSequence),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::A, SampleCode::B, SampleCode::C], &assets),
    );
    check(
        &mut data,
        SearchFilters {
            mime: Some("image/png".to_string()),
            ..SearchFilters::default()
        },
        ids(
            &[SampleCode::A, SampleCode::B, SampleCode::C, SampleCode::D],
            &assets,
        ),
    );
    check(
        &mut data,
        SearchFilters {
            mime: Some("image/jpeg".to_string()),
            ..SearchFilters::default()
        },
        Vec::new(),
    );
    check(
        &mut data,
        SearchFilters {
            width: Some(256),
            height: Some(128),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::A, SampleCode::B, SampleCode::C], &assets),
    );
    check(
        &mut data,
        SearchFilters {
            width: Some(64),
            height: Some(64),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::D], &assets),
    );
    // Single mode cell size equals source size and is known.
    check(
        &mut data,
        SearchFilters {
            cell_size: Some(Size {
                width: 64,
                height: 64,
            }),
            ..SearchFilters::default()
        },
        ids(
            &[SampleCode::A, SampleCode::B, SampleCode::C, SampleCode::D],
            &assets,
        ),
    );
    check(
        &mut data,
        SearchFilters {
            cell_size: Some(Size {
                width: 32,
                height: 32,
            }),
            ..SearchFilters::default()
        },
        Vec::new(),
    );
    check(
        &mut data,
        SearchFilters {
            transparent: Some(true),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::A, SampleCode::B, SampleCode::C], &assets),
    );
    // D has an alpha channel but zero transparent pixels.
    check(
        &mut data,
        SearchFilters {
            transparent: Some(false),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::D], &assets),
    );
    check(
        &mut data,
        SearchFilters {
            has_alpha_channel: Some(true),
            ..SearchFilters::default()
        },
        ids(
            &[SampleCode::A, SampleCode::B, SampleCode::C, SampleCode::D],
            &assets,
        ),
    );
    check(
        &mut data,
        SearchFilters {
            has_alpha_channel: Some(false),
            ..SearchFilters::default()
        },
        Vec::new(),
    );
    check(
        &mut data,
        SearchFilters {
            frame_structure_mode: Some(FrameStructureMode::Grid),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::A, SampleCode::B, SampleCode::C], &assets),
    );
    check(
        &mut data,
        SearchFilters {
            frame_structure_mode: Some(FrameStructureMode::Single),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::D], &assets),
    );
    check(
        &mut data,
        SearchFilters {
            frame_structure_mode: Some(FrameStructureMode::Explicit),
            ..SearchFilters::default()
        },
        Vec::new(),
    );
    check(
        &mut data,
        SearchFilters {
            slot_count: Some(8),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::A, SampleCode::B, SampleCode::C], &assets),
    );
    check(
        &mut data,
        SearchFilters {
            slot_count: Some(1),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::D], &assets),
    );
    check(
        &mut data,
        SearchFilters {
            playback_frame_count: Some(7),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::A, SampleCode::C], &assets),
    );
    check(
        &mut data,
        SearchFilters {
            playback_frame_count: Some(8),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::B], &assets),
    );
    // D has no sequence facts: explicit sequence filters exclude it.
    check(
        &mut data,
        SearchFilters {
            fps: Some(12.0),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::A, SampleCode::B, SampleCode::C], &assets),
    );
    check(
        &mut data,
        SearchFilters {
            fps: Some(24.0),
            ..SearchFilters::default()
        },
        Vec::new(),
    );
    check(
        &mut data,
        SearchFilters {
            loop_play: Some(false),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::A, SampleCode::B], &assets),
    );
    check(
        &mut data,
        SearchFilters {
            loop_play: Some(true),
            ..SearchFilters::default()
        },
        ids(&[SampleCode::C], &assets),
    );
    check(
        &mut data,
        SearchFilters {
            playback_frame_count: Some(1),
            ..SearchFilters::default()
        },
        Vec::new(),
    );
    check(
        &mut data,
        SearchFilters {
            tags: Some(vec![" 向上爆发 ".to_string(), "灰白".to_string()]),
            ..SearchFilters::default()
        },
        ids(
            &[SampleCode::A, SampleCode::B, SampleCode::C, SampleCode::D],
            &assets,
        ),
    );
    check(
        &mut data,
        SearchFilters {
            tags: Some(vec!["gray".to_string()]),
            ..SearchFilters::default()
        },
        ids(
            &[SampleCode::A, SampleCode::B, SampleCode::C, SampleCode::D],
            &assets,
        ),
    );
    check(
        &mut data,
        SearchFilters {
            missing_fields: Some(vec!["category".to_string(), "notes".to_string()]),
            ..SearchFilters::default()
        },
        ids(
            &[SampleCode::A, SampleCode::B, SampleCode::C, SampleCode::D],
            &assets,
        ),
    );
    check(
        &mut data,
        SearchFilters {
            missing_fields: Some(vec!["title".to_string()]),
            ..SearchFilters::default()
        },
        Vec::new(),
    );

    // Additional assets: multi-sequence and missing metadata.
    let multi = ImportManifestItem {
        source: "a/upward_burst.png".to_string(),
        metadata: Some(MetadataFields {
            title: Some("多序列测试".to_string()),
            tags: vec!["多序列".to_string()],
            ..MetadataFields::default()
        }),
        frame_structure: Some(FrameStructureSpec {
            mode: FrameStructureMode::Grid,
            grid: Some(GridSpec {
                columns: 4,
                rows: 2,
                origin: [0, 0],
                cell: [64, 64],
                gap: [0, 0],
                order: FrameOrder::RowMajor,
            }),
            empty_keys: Some(vec!["f07".to_string()]),
            frames: None,
            sequences: Some(vec![
                SequenceSpec {
                    name: "loop7".to_string(),
                    frames: samples::atlas_sequence_frames(false),
                    fps: Some(12.0),
                    frame_durations_ms: None,
                    loop_play: true,
                    pivot: None,
                },
                SequenceSpec {
                    name: "once8".to_string(),
                    frames: samples::atlas_sequence_frames(true),
                    fps: Some(12.0),
                    frame_durations_ms: None,
                    loop_play: false,
                    pivot: None,
                },
            ]),
        }),
        files: None,
        placement: None,
    };
    let missing = ImportManifestItem {
        source: "d/upward_burst.png".to_string(),
        metadata: Some(MetadataFields {
            summary: Some("has summary".to_string()),
            ..MetadataFields::default()
        }),
        frame_structure: Some(FrameStructureSpec {
            mode: FrameStructureMode::Single,
            grid: None,
            empty_keys: None,
            sequences: None,
            frames: None,
        }),
        files: None,
        placement: None,
    };
    let (_, extra_assets) = import_manifest(
        &mut admin,
        &root_id,
        ImportManifest {
            items: vec![multi, missing],
        },
    );
    wait_index_ready(&workspace.library, 6);
    let multi_id = extra_assets[0].asset_id.clone();
    let missing_id = extra_assets[1].asset_id.clone();

    // Same Sequence must satisfy all sequence filters.
    let none = search(
        &mut data,
        None,
        SearchFilters {
            playback_frame_count: Some(7),
            fps: Some(12.0),
            loop_play: Some(false),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("same sequence none");
    assert!(none.items.iter().all(|card| card.asset_id != multi_id));
    assert!(
        none.items
            .iter()
            .all(|card| card.asset_id != assets[&SampleCode::D].asset_id)
    );

    let matched = search(
        &mut data,
        None,
        SearchFilters {
            playback_frame_count: Some(7),
            loop_play: Some(true),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("multi sequence match");
    let card = matched
        .items
        .iter()
        .find(|card| card.asset_id == multi_id)
        .expect("multi asset matched");
    assert_eq!(card.matched_sequence.as_deref(), Some("loop7"));
    assert_eq!(card.facts.playback_frame_count, Some(7));
    assert_eq!(card.facts.loop_play, Some(true));

    let matched_once = search(
        &mut data,
        None,
        SearchFilters {
            playback_frame_count: Some(8),
            loop_play: Some(false),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("multi once match");
    let card = matched_once
        .items
        .iter()
        .find(|card| card.asset_id == multi_id)
        .expect("multi asset matched once8");
    assert_eq!(card.matched_sequence.as_deref(), Some("once8"));
    assert_eq!(card.facts.playback_frame_count, Some(8));

    // missing_fields: all listed fields must be missing; unknown field name rejected.
    let missing_result = search(
        &mut data,
        None,
        SearchFilters {
            missing_fields: Some(vec!["title".to_string(), "tags".to_string()]),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("missing fields");
    assert_eq!(search_ids(&missing_result), vec![missing_id.clone()]);
    let none_missing = search(
        &mut data,
        None,
        SearchFilters {
            missing_fields: Some(vec!["title".to_string(), "summary".to_string()]),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("missing title+summary");
    assert!(
        none_missing
            .items
            .iter()
            .all(|card| card.asset_id != missing_id)
    );

    let error = expect_api_error(data.call_value(
        "assets.search",
        json!({ "filters": { "missing_fields": ["sha256"] } }),
        None,
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.get("field").and_then(Value::as_str),
        Some("missing_fields")
    );

    // Unfiltered search returns every active asset.
    let everything = search(
        &mut data,
        None,
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("all");
    assert_eq!(everything.items.len(), 6);

    proc.stop();
}

#[test]
fn lexical_matching_aliases_chinese_fallback_and_reason_fields() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_samples(&mut admin, &workspace);
    wait_index_ready(&workspace.library, 4);
    let session = issue_session(&mut admin, "lex-ro", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");

    let all_ids = {
        let mut ids: Vec<String> = assets
            .values()
            .map(|asset| asset.asset_id.clone())
            .collect();
        ids.sort();
        ids
    };

    for query in [
        "向上",
        "爆发",
        "灰白",
        "gray",
        "grey",
        "upward burst",
        "upward_burst",
        "向上 burst",
    ] {
        let result = search(
            &mut data,
            Some(query),
            SearchFilters::default(),
            Some(50),
            None,
            None,
        )
        .unwrap_or_else(|error| panic!("query {query} failed: {error}"));
        let mut ids = search_ids(&result);
        ids.sort();
        assert_eq!(ids, all_ids, "query {query} should match all four samples");
    }

    // Chinese short-term fallback reasons point at real fields.
    let short = search(
        &mut data,
        Some("向上"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("向上");
    let card = &short.items[0];
    assert!(card.reasons.iter().any(|r| r.field == "title"));
    assert!(
        card.reasons
            .iter()
            .all(|r| r.kind == shiori_api::HitReasonKind::Lexical)
    );

    // Alias query reason reflects tags/aliases.
    let alias = search(
        &mut data,
        Some("gray"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("gray");
    assert!(
        alias
            .items
            .iter()
            .all(|card| card.reasons.iter().any(|r| r.field == "tags"))
    );

    // Filename hit.
    let filename = search(
        &mut data,
        Some("upward_burst"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("filename");
    assert!(
        filename
            .items
            .iter()
            .all(|card| card.reasons.iter().any(|r| r.field == "filename"))
    );

    // Summary and description hits.
    let energy = search(
        &mut data,
        Some("能量"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("能量");
    let mut energy_ids: Vec<String> = energy
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    energy_ids.sort();
    let mut expected_energy = vec![
        assets[&SampleCode::A].asset_id.clone(),
        assets[&SampleCode::B].asset_id.clone(),
        assets[&SampleCode::C].asset_id.clone(),
    ];
    expected_energy.sort();
    assert_eq!(energy_ids, expected_energy);
    assert!(
        energy
            .items
            .iter()
            .all(|card| card.reasons.iter().any(|r| r.field == "summary"))
    );

    let series = search(
        &mut data,
        Some("系列"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("系列");
    let mut series_ids: Vec<String> = series
        .items
        .iter()
        .map(|card| card.asset_id.clone())
        .collect();
    series_ids.sort();
    assert_eq!(series_ids, expected_energy);
    assert!(
        series
            .items
            .iter()
            .all(|card| card.reasons.iter().any(|r| r.field == "description"))
    );

    // No result yields actionable suggestions.
    let empty = search(
        &mut data,
        Some("不存在的关键词zzz"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("empty");
    assert!(empty.items.is_empty());
    assert!(!empty.suggestions.is_empty());

    // Equal scores for identical A/B/C docs tie-break by asset_id ascending.
    let tied = search(
        &mut data,
        Some("向上爆发"),
        SearchFilters {
            asset_class: Some(AssetClass::FrameSequence),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("tied");
    let mut expected_abc = vec![
        assets[&SampleCode::A].asset_id.clone(),
        assets[&SampleCode::B].asset_id.clone(),
        assets[&SampleCode::C].asset_id.clone(),
    ];
    expected_abc.sort();
    assert_eq!(search_ids(&tied), expected_abc);

    proc.stop();
}

#[test]
fn chinese_stopword_splits_keep_single_char_terms_and_retrieve() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_samples(&mut admin, &workspace);
    wait_index_ready(&workspace.library, 4);

    let a = assets[&SampleCode::A].clone();
    admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.asset_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    patch: MetadataPatch {
                        title: Some("拖尾".to_string()),
                        summary: Some("拖尾与风".to_string()),
                        ..MetadataPatch::default()
                    },
                    mode: None,
                }],
                atomic: None,
            },
            None,
        )
        .expect("update A metadata");
    wait_until(Duration::from_secs(10), || {
        let db = open_db(&workspace.library);
        if count(
            &db,
            "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
        ) != 0
        {
            return false;
        }
        db.query_row(
            "SELECT title, summary FROM search_documents WHERE asset_id = ?1",
            rusqlite::params![a.asset_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .map(|(title, summary)| title == "拖尾" && summary == "拖尾与风")
        .unwrap_or(false)
    });

    let session = issue_session(&mut admin, "stopword-ro", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");

    let split = search(
        &mut data,
        Some("拖尾与风"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("拖尾与风");
    assert_eq!(split.interpretation.terms, vec!["拖尾", "风"]);
    assert!(
        search_ids(&split).contains(&a.asset_id),
        "拖尾与风 should retrieve the asset whose summary contains 风: {:?}",
        split.items
    );
    let card = split
        .items
        .iter()
        .find(|card| card.asset_id == a.asset_id)
        .expect("A card");
    assert!(
        card.reasons
            .iter()
            .any(|reason| reason.field == "summary" && reason.detail.contains('风')),
        "expected a summary hit for 风: {:?}",
        card.reasons
    );

    let red_light = search(
        &mut data,
        Some("红色的光"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("红色的光");
    assert_eq!(red_light.interpretation.terms, vec!["红色", "光"]);

    let wind = search(
        &mut data,
        Some("风"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("风");
    assert_eq!(wind.interpretation.terms, vec!["风"]);
    assert!(search_ids(&wind).contains(&a.asset_id));

    let grayish = search(
        &mut data,
        Some("灰白色"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("灰白色");
    assert_eq!(grayish.interpretation.terms, vec!["灰白"]);

    let alternating = search(
        &mut data,
        Some("红与灰"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("红与灰");
    assert_eq!(alternating.interpretation.terms, vec!["红", "灰"]);

    let separated = search(
        &mut data,
        Some("灰白与色"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("灰白与色");
    assert_eq!(separated.interpretation.terms, vec!["灰白", "色"]);

    proc.stop();
}

fn decode_b64(value: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(value)
        .expect("base64 decode")
}

#[test]
fn search_previews_inline_pause_resume_and_static_rules() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_samples(&mut admin, &workspace);
    wait_index_ready(&workspace.library, 4);
    let session = issue_session(&mut admin, "preview-ro", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");
    let filters = target_filters();

    // Contact sheet without inline still records a readable preview index.
    let no_inline = search(
        &mut data,
        Some("向上爆发"),
        filters.clone(),
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::ContactSheet,
            background: Some(PreviewBackground::Dark),
            inline: Some(false),
            columns: Some(2),
            max_size: None,
        }),
    )
    .expect("preview no inline");
    assert_eq!(no_inline.items.len(), 1);
    let card = &no_inline.items[0];
    assert!(card.inline_preview.is_none());
    assert!(!no_inline.truncated);
    let preview_ref = card.preview_ref.clone().expect("preview_ref");
    assert_eq!(preview_ref.kind, PreviewKind::ContactSheet);
    assert_eq!(preview_ref.background, PreviewBackground::Dark);
    assert!(preview_ref.preview_id.starts_with("pv_"));
    let read = admin
        .previews_read(&shiori_api::PreviewReadParams {
            preview_id: preview_ref.preview_id.clone(),
            max_size: None,
        })
        .expect("read preview from search ref");
    assert_eq!(read.preview.preview_id, preview_ref.preview_id);
    assert_eq!(read.preview.frames.len(), 7);
    assert_eq!(read.preview.frames[0].frame_key, "f00");
    assert_eq!(read.preview.frames[4].frame_key, "f04");
    assert_eq!(read.preview.frames[4].label, 5);

    // Inline contact sheet returns PNG with numbered mapping, identical to previews.read.
    let inline_result = search(
        &mut data,
        Some("向上爆发"),
        filters.clone(),
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::ContactSheet,
            background: Some(PreviewBackground::Checkerboard),
            inline: Some(true),
            columns: Some(3),
            max_size: None,
        }),
    )
    .expect("inline contact sheet");
    let card = &inline_result.items[0];
    let inline = card.inline_preview.clone().expect("inline preview");
    assert_eq!(inline.preview.kind, PreviewKind::ContactSheet);
    assert_eq!(inline.preview.background, PreviewBackground::Checkerboard);
    assert_eq!(inline.preview.frames.len(), 7);
    for (index, frame) in inline.preview.frames.iter().enumerate() {
        assert_eq!(frame.label, index as u32 + 1);
        assert_eq!(frame.frame_key, format!("f{index:02}"));
    }
    let bytes = decode_b64(&inline.data_base64);
    assert_eq!(
        &bytes[..8],
        &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]
    );
    assert_eq!(bytes.len() as u64, inline.byte_length);
    assert_eq!(
        shiori_core::process::auth::sha256_hex(&bytes),
        inline.image_sha256
    );
    assert_eq!(card.processing.previews, shiori_api::ProcessingState::Ready);
    let read_inline = admin
        .previews_read(&shiori_api::PreviewReadParams {
            preview_id: inline.preview.preview_id.clone(),
            max_size: None,
        })
        .expect("read inline preview");
    assert_eq!(decode_b64(&read_inline.data_base64), bytes);
    assert_eq!(read_inline.preview, inline.preview);
    assert_eq!(
        read_inline.preview.preview_id,
        card.preview_ref.as_ref().unwrap().preview_id
    );

    // Filmstrip A: 7 frames, labels 1..7 and sequential timing.
    let film = search(
        &mut data,
        Some("向上爆发"),
        filters.clone(),
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::Filmstrip,
            background: None,
            inline: Some(true),
            columns: None,
            max_size: None,
        }),
    )
    .expect("filmstrip inline");
    let film_card = &film.items[0];
    let film_inline = film_card.inline_preview.clone().expect("film inline");
    assert_eq!(film_inline.preview.kind, PreviewKind::Filmstrip);
    assert_eq!(film_inline.preview.frames.len(), 7);
    assert_eq!(film_inline.preview.frames[0].time_ms, Some(0.0));
    assert_eq!(film_inline.preview.frames[6].frame_key, "f06");
    assert!((film_inline.preview.frames[6].time_ms.unwrap() - 500.0).abs() < 1e-6);

    // Static D: filmstrip has no preview, contact_sheet uses the single frame.
    let static_filter = SearchFilters {
        asset_class: Some(AssetClass::StaticImage),
        ..SearchFilters::default()
    };
    let static_film = search(
        &mut data,
        None,
        static_filter.clone(),
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::Filmstrip,
            background: None,
            inline: Some(true),
            columns: None,
            max_size: None,
        }),
    )
    .expect("static filmstrip");
    assert_eq!(static_film.items.len(), 1);
    assert!(static_film.items[0].preview_ref.is_none());
    assert!(static_film.items[0].inline_preview.is_none());
    assert!(static_film.truncated);
    assert!(
        static_film
            .truncation_reasons
            .iter()
            .any(|reason| reason == "inline_preview_unavailable")
    );

    let static_sheet = search(
        &mut data,
        None,
        static_filter,
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::ContactSheet,
            background: None,
            inline: Some(true),
            columns: None,
            max_size: None,
        }),
    )
    .expect("static contact sheet");
    let static_inline = static_sheet.items[0]
        .inline_preview
        .clone()
        .expect("static inline");
    assert_eq!(static_inline.preview.frames.len(), 1);
    assert_eq!(static_inline.preview.frames[0].frame_key, "f00");

    // B filmstrip includes trailing empty frame; C loop differs.
    let b_film = admin
        .previews_get(&shiori_api::PreviewsGetParams {
            asset_id: assets[&SampleCode::B].asset_id.clone(),
            version_id: None,
            kind: PreviewKind::Filmstrip,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: None,
            columns: None,
        })
        .expect("B filmstrip");
    assert_eq!(b_film.frames.len(), 8);
    assert!(b_film.frames[7].empty);
    assert_eq!(b_film.frames[7].frame_key, "f07");

    // Pause derived processing: preview_ref remains deterministic, inline omitted.
    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause derived");
    let paused = search(
        &mut data,
        Some("向上爆发"),
        filters.clone(),
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::ContactSheet,
            background: Some(PreviewBackground::Checkerboard),
            inline: Some(true),
            columns: Some(3),
            max_size: None,
        }),
    )
    .expect("paused search");
    let paused_card = &paused.items[0];
    assert!(paused_card.inline_preview.is_none());
    assert_eq!(
        paused_card.preview_ref.as_ref().unwrap().preview_id,
        inline.preview.preview_id
    );
    assert!(paused.truncated);
    assert!(
        paused
            .truncation_reasons
            .iter()
            .any(|reason| reason == "inline_preview_not_ready")
    );
    assert!(paused_card.processing.derived_paused);
    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    wait_until(Duration::from_secs(5), || {
        let db = open_db(&workspace.library);
        count(
            &db,
            "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
        ) == 0
    });
    let resumed = search(
        &mut data,
        Some("向上爆发"),
        filters,
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::ContactSheet,
            background: Some(PreviewBackground::Checkerboard),
            inline: Some(true),
            columns: Some(3),
            max_size: None,
        }),
    )
    .expect("resumed search");
    assert!(resumed.items[0].inline_preview.is_some());
    assert!(!resumed.truncated);

    proc.stop();
}

#[test]
fn facets_counts_unknowns_aliases_ordering_and_validation() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let _assets = import_samples(&mut admin, &workspace);
    wait_index_ready(&workspace.library, 4);
    let session = issue_session(&mut admin, "facets-ro", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");

    let result = data
        .facets_list(&FacetsListParams {
            filters: None,
            fields: None,
        })
        .expect("facets");
    let expected_fields = [
        "asset_class",
        "mime",
        "frame_structure_mode",
        "transparent",
        "has_alpha_channel",
        "slot_count",
        "playback_frame_count",
        "fps",
        "loop",
        "tags",
        "series",
        "collection",
    ];
    let names: Vec<&str> = result
        .fields
        .iter()
        .map(|field| field.name.as_str())
        .collect();
    assert_eq!(names, expected_fields);
    let by_name: BTreeMap<&str, &shiori_api::FacetField> = result
        .fields
        .iter()
        .map(|field| (field.name.as_str(), field))
        .collect();

    let value_map = |field: &shiori_api::FacetField| -> BTreeMap<String, (u64, Vec<String>)> {
        field
            .values
            .iter()
            .map(|value| (value.value.clone(), (value.count, value.aliases.clone())))
            .collect()
    };

    let class_values = value_map(by_name["asset_class"]);
    assert_eq!(class_values["frame_sequence"].0, 3);
    assert_eq!(class_values["static_image"].0, 1);
    assert_eq!(by_name["asset_class"].values[0].value, "frame_sequence");
    assert_eq!(
        by_name["asset_class"].value_type,
        shiori_api::FacetValueType::Enum
    );
    assert_eq!(by_name["asset_class"].unknown_count, 0);

    assert_eq!(value_map(by_name["mime"])["image/png"].0, 4);

    let mode_values = value_map(by_name["frame_structure_mode"]);
    assert_eq!(mode_values["grid"].0, 3);
    assert_eq!(mode_values["single"].0, 1);

    let transparent_values = value_map(by_name["transparent"]);
    assert_eq!(transparent_values["true"].0, 3);
    assert_eq!(transparent_values["false"].0, 1);
    assert_eq!(
        by_name["transparent"].value_type,
        shiori_api::FacetValueType::Boolean
    );

    let alpha_values = value_map(by_name["has_alpha_channel"]);
    assert_eq!(alpha_values["true"].0, 4);

    let slots = value_map(by_name["slot_count"]);
    assert_eq!(slots["8"].0, 3);
    assert_eq!(slots["1"].0, 1);
    assert_eq!(by_name["slot_count"].values[0].value, "8");

    let playback = value_map(by_name["playback_frame_count"]);
    assert_eq!(playback["7"].0, 2);
    assert_eq!(playback["8"].0, 1);
    assert_eq!(by_name["playback_frame_count"].unknown_count, 1);
    assert_eq!(
        by_name["playback_frame_count"].value_type,
        shiori_api::FacetValueType::Integer
    );

    let fps = value_map(by_name["fps"]);
    assert_eq!(fps["12"].0, 3);
    assert_eq!(by_name["fps"].unknown_count, 1);
    assert_eq!(
        by_name["fps"].value_type,
        shiori_api::FacetValueType::Number
    );

    let loop_values = value_map(by_name["loop"]);
    assert_eq!(loop_values["false"].0, 2);
    assert_eq!(loop_values["true"].0, 1);
    assert_eq!(by_name["loop"].unknown_count, 1);
    assert_eq!(
        by_name["loop"].values[0].value, "false",
        "values sorted by count desc then value asc"
    );

    let tags = value_map(by_name["tags"]);
    assert_eq!(tags["向上爆发"].0, 4);
    assert_eq!(tags["灰白"].0, 4);
    assert_eq!(tags["爆发"].0, 4);
    assert_eq!(
        tags["向上爆发"].1,
        vec![
            "upward_burst".to_string(),
            "upward burst".to_string(),
            "upward-burst".to_string()
        ]
    );
    assert!(tags["灰白"].1.iter().any(|alias| alias == "gray"));
    assert!(tags["灰白"].1.iter().any(|alias| alias == "grey"));
    assert_eq!(
        tags["爆发"].1,
        vec!["burst".to_string(), "explosion".to_string()]
    );
    assert_eq!(by_name["tags"].unknown_count, 0);
    assert_eq!(
        by_name["tags"].value_type,
        shiori_api::FacetValueType::String
    );

    // Sorted by count desc then value asc for every field.
    for field in &result.fields {
        for pair in field.values.windows(2) {
            assert!(
                pair[0].count > pair[1].count
                    || (pair[0].count == pair[1].count && pair[0].value <= pair[1].value),
                "unsorted values in {}: {:?}",
                field.name,
                field.values
            );
        }
    }

    // Filters are applied before counting.
    let filtered = data
        .facets_list(&FacetsListParams {
            filters: Some(SearchFilters {
                transparent: Some(true),
                ..SearchFilters::default()
            }),
            fields: Some(vec![
                "playback_frame_count".to_string(),
                "loop".to_string(),
                "tags".to_string(),
            ]),
        })
        .expect("filtered facets");
    assert_eq!(filtered.fields.len(), 3);
    assert_eq!(filtered.fields[0].name, "playback_frame_count");
    assert_eq!(filtered.fields[0].unknown_count, 0);
    let filtered_playback = value_map(&filtered.fields[0]);
    assert_eq!(filtered_playback["7"].0, 2);
    assert_eq!(filtered_playback["8"].0, 1);
    let filtered_loop = value_map(&filtered.fields[1]);
    assert_eq!(filtered_loop["false"].0, 2);
    assert_eq!(filtered_loop["true"].0, 1);
    assert_eq!(value_map(&filtered.fields[2])["向上爆发"].0, 3);

    // Static candidate has unknown sequence facts.
    let static_facets = data
        .facets_list(&FacetsListParams {
            filters: Some(SearchFilters {
                transparent: Some(false),
                ..SearchFilters::default()
            }),
            fields: Some(vec!["playback_frame_count".to_string(), "tags".to_string()]),
        })
        .expect("static facets");
    assert_eq!(static_facets.fields[0].values.len(), 0);
    assert_eq!(static_facets.fields[0].unknown_count, 1);
    assert_eq!(value_map(&static_facets.fields[1])["向上爆发"].0, 1);

    // Facet candidate counts agree with search candidate counts.
    let search_count = search(
        &mut data,
        None,
        SearchFilters {
            transparent: Some(true),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("search");
    assert_eq!(search_count.items.len(), 3);

    let error = expect_api_error(data.call_value(
        "facets.list",
        json!({ "fields": ["color_space"] }),
        None,
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.message, "unknown facet field");
    assert_eq!(
        error.details.get("field").and_then(Value::as_str),
        Some("color_space")
    );
    assert_eq!(
        error.details.get("reason").and_then(Value::as_str),
        Some("unknown_field")
    );

    let error = expect_api_error(data.call_value(
        "facets.list",
        json!({ "filters": { "transparency": true } }),
        None,
    ));
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.details.get("field").and_then(Value::as_str),
        Some("transparency")
    );

    proc.stop();
}

#[test]
fn facets_sequence_fields_follow_matched_sequence() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let item = ImportManifestItem {
        source: SampleCode::A.relative_path().to_string(),
        metadata: Some(samples::sample_metadata(SampleCode::A)),
        frame_structure: Some(FrameStructureSpec {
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
            ]),
        }),
        files: None,
        placement: None,
    };
    let (_, assets) = import_manifest(&mut admin, &root_id, ImportManifest { items: vec![item] });
    wait_index_ready(&workspace.library, 1);
    let session = issue_session(&mut admin, "facets-seq-ro", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");

    let filters = SearchFilters {
        playback_frame_count: Some(2),
        fps: Some(24.0),
        loop_play: Some(true),
        ..SearchFilters::default()
    };
    let matched =
        search(&mut data, None, filters.clone(), Some(50), None, None).expect("sequence search");
    assert_eq!(matched.items.len(), 1);
    let card = &matched.items[0];
    assert_eq!(card.asset_id, assets[0].asset_id);
    assert_eq!(card.matched_sequence.as_deref(), Some("short"));
    assert_eq!(card.facts.playback_frame_count, Some(2));
    assert_eq!(card.facts.fps, Some(24.0));
    assert_eq!(card.facts.loop_play, Some(true));

    let sequence_fields = vec![
        "playback_frame_count".to_string(),
        "fps".to_string(),
        "loop".to_string(),
    ];
    let facets = data
        .facets_list(&FacetsListParams {
            filters: Some(filters),
            fields: Some(sequence_fields.clone()),
        })
        .expect("sequence facets");
    assert_eq!(facets.fields.len(), 3);
    let by_name: BTreeMap<&str, &shiori_api::FacetField> = facets
        .fields
        .iter()
        .map(|field| (field.name.as_str(), field))
        .collect();
    for (name, expected_value) in [
        ("playback_frame_count", "2"),
        ("fps", "24"),
        ("loop", "true"),
    ] {
        let field = by_name[name];
        assert_eq!(field.values.len(), 1, "field {name}");
        assert_eq!(field.values[0].value, expected_value, "field {name}");
        assert_eq!(field.values[0].count, 1, "field {name}");
        assert_eq!(field.unknown_count, 0, "field {name}");
    }

    // Without sequence filters, facets fall back to the default sequence summary.
    let default_facets = data
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(sequence_fields.clone()),
        })
        .expect("default facets");
    let by_name: BTreeMap<&str, &shiori_api::FacetField> = default_facets
        .fields
        .iter()
        .map(|field| (field.name.as_str(), field))
        .collect();
    for (name, expected_value) in [
        ("playback_frame_count", "7"),
        ("fps", "12"),
        ("loop", "false"),
    ] {
        let field = by_name[name];
        assert_eq!(field.values.len(), 1, "field {name}");
        assert_eq!(field.values[0].value, expected_value, "field {name}");
        assert_eq!(field.values[0].count, 1, "field {name}");
        assert_eq!(field.unknown_count, 0, "field {name}");
    }

    // A non-sequence filter also falls back to the default sequence summary.
    let class_facets = data
        .facets_list(&FacetsListParams {
            filters: Some(SearchFilters {
                asset_class: Some(AssetClass::FrameSequence),
                ..SearchFilters::default()
            }),
            fields: Some(sequence_fields),
        })
        .expect("class facets");
    let by_name: BTreeMap<&str, &shiori_api::FacetField> = class_facets
        .fields
        .iter()
        .map(|field| (field.name.as_str(), field))
        .collect();
    assert_eq!(by_name["playback_frame_count"].values[0].value, "7");
    assert_eq!(by_name["fps"].values[0].value, "12");
    assert_eq!(by_name["loop"].values[0].value, "false");

    proc.stop();
}

#[test]
fn lifecycle_version_index_lag_rebuild_and_read_only_side_effects() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    admin
        .admin_maintenance_pause_derived(None)
        .expect("pause before import");
    let root_id = add_root(&mut admin, &workspace.samples_root);
    let manifest_bytes = fs::read(&workspace.manifest_path).expect("manifest");
    let manifest: ImportManifest = serde_json::from_slice(&manifest_bytes).expect("manifest");
    let (_, imported) = import_manifest(&mut admin, &root_id, manifest);
    let assets: HashMap<SampleCode, ImportedAsset> = SampleCode::ALL
        .iter()
        .zip(imported)
        .map(|(code, asset)| (*code, asset))
        .collect();
    let session = issue_session(&mut admin, "lifecycle-ro", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");

    // While derived is paused and the index is empty, authoritative fallback works.
    let paused_target = search(
        &mut data,
        Some("向上爆发"),
        target_filters(),
        None,
        None,
        Some(SearchPreviewRequest {
            kind: PreviewKind::ContactSheet,
            background: None,
            inline: Some(true),
            columns: None,
            max_size: None,
        }),
    )
    .expect("paused target");
    assert_eq!(paused_target.items.len(), 1);
    assert_eq!(
        paused_target.items[0].asset_id,
        assets[&SampleCode::A].asset_id
    );
    assert_eq!(paused_target.retrieval.coverage.total_active, 4);
    assert_eq!(paused_target.retrieval.coverage.lexical_indexed, 0);
    assert!(paused_target.items[0].processing.derived_paused);
    assert_eq!(
        paused_target.items[0].processing.search_index,
        shiori_api::ProcessingState::Pending
    );
    assert_eq!(
        paused_target.items[0].processing.previews,
        shiori_api::ProcessingState::Pending
    );
    assert!(paused_target.items[0].inline_preview.is_none());
    assert!(paused_target.truncated);
    assert!(
        paused_target
            .truncation_reasons
            .iter()
            .any(|reason| reason == "inline_preview_not_ready")
    );
    assert!(
        paused_target
            .retrieval
            .notes
            .iter()
            .any(|note| note.contains("paused"))
    );
    {
        let db = open_db(&workspace.library);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM search_documents"), 0);
        assert!(
            count(
                &db,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL"
            ) >= 4
        );
    }

    // Facets also work from authoritative data while paused.
    let paused_facets = data
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec![
                "asset_class".to_string(),
                "playback_frame_count".to_string(),
            ]),
        })
        .expect("paused facets");
    assert_eq!(paused_facets.fields[0].values[0].value, "frame_sequence");
    assert_eq!(paused_facets.fields[0].values[0].count, 3);

    // Update A metadata (old terms must stop matching), replace C content
    // (old sequence facts must stop matching), trash and purge B.
    let a = assets[&SampleCode::A].clone();
    admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.asset_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    patch: MetadataPatch {
                        title: Some("新标题".to_string()),
                        summary: Some("新摘要".to_string()),
                        description: Some("新描述".to_string()),
                        tags_remove: Some(vec![
                            "向上爆发".to_string(),
                            "灰白".to_string(),
                            "爆发".to_string(),
                        ]),
                        tags_add: Some(vec!["新标签".to_string()]),
                        ..MetadataPatch::default()
                    },
                    mode: None,
                }],
                atomic: None,
            },
            None,
        )
        .expect("update A metadata");

    let c = assets[&SampleCode::C].clone();
    let replaced = admin
        .assets_replace_content(
            &ReplaceContentParams {
                asset_id: c.asset_id.clone(),
                expected_version: c.version_id.clone(),
                root_id: Some(root_id.clone()),
                source: "d/upward_burst.png".to_string(),
                frame_structure: None,
                dry_run: None,
                files: None,
                upload_id: None,
                reuse_frame_structure: None,
            },
            None,
        )
        .expect("replace C content");
    let c_new_version = replaced.current_version_id.clone();
    assert_ne!(c_new_version, c.version_id);

    let b = assets[&SampleCode::B].clone();
    admin
        .assets_trash(
            &TrashParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: b.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash B");
    {
        let db = open_db(&workspace.library);
        db.execute(
            "UPDATE assets SET purge_after_epoch = 1, purge_after = '2000-01-01T00:00:00Z'
             WHERE asset_id = ?1",
            rusqlite::params![b.asset_id],
        )
        .unwrap();
    }
    admin
        .admin_maintenance_gc(
            &shiori_api::GcParams {
                min_age_seconds: Some(0),
            },
            None,
        )
        .expect("gc purges B");
    let b_view = admin
        .assets_get(&AssetsGetParams {
            items: vec![AssetGetRequest {
                asset_id: b.asset_id.clone(),
                version_id: None,
            }],
            include_suggestions: None,
        })
        .expect("get B after purge");
    assert!(!b_view.items[0].ok);

    // Replay queries while paused: B gone, A old terms gone, C old structure gone.
    let search_old_terms = search(
        &mut data,
        Some("灰白"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("old terms after change");
    let mut old_term_ids = search_ids(&search_old_terms);
    old_term_ids.sort();
    let mut expected_remaining = vec![c.asset_id.clone(), assets[&SampleCode::D].asset_id.clone()];
    expected_remaining.sort();
    assert_eq!(old_term_ids, expected_remaining);
    assert!(!old_term_ids.contains(&a.asset_id));
    assert!(!old_term_ids.contains(&b.asset_id));

    let search_new_title = search(
        &mut data,
        Some("新标题"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("new title");
    assert_eq!(search_ids(&search_new_title), vec![a.asset_id.clone()]);
    assert_eq!(search_new_title.items[0].version_id, a.version_id);
    assert_eq!(search_new_title.retrieval.coverage.total_active, 3);
    assert_eq!(search_new_title.retrieval.coverage.lexical_indexed, 0);

    let grid_search = search(
        &mut data,
        None,
        SearchFilters {
            frame_structure_mode: Some(FrameStructureMode::Grid),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("grid");
    assert_eq!(search_ids(&grid_search), vec![a.asset_id.clone()]);
    let static_search = search(
        &mut data,
        None,
        SearchFilters {
            asset_class: Some(AssetClass::StaticImage),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("static");
    let mut static_ids = search_ids(&static_search);
    static_ids.sort();
    let mut expected_static = vec![c.asset_id.clone(), assets[&SampleCode::D].asset_id.clone()];
    expected_static.sort();
    assert_eq!(static_ids, expected_static);
    let c_card = static_search
        .items
        .iter()
        .find(|card| card.asset_id == c.asset_id)
        .expect("C card");
    assert_eq!(c_card.version_id, c_new_version);
    assert_eq!(
        c_card.facts.frame_structure_mode,
        FrameStructureMode::Single
    );
    assert_eq!(c_card.facts.slot_count, 1);
    assert_eq!(c_card.facts.playback_frame_count, None);
    assert_eq!(c_card.facts.fps, None);
    assert_eq!(c_card.facts.loop_play, None);
    let old_structure = search(
        &mut data,
        None,
        SearchFilters {
            playback_frame_count: Some(7),
            loop_play: Some(true),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("old C structure");
    assert!(
        old_structure
            .items
            .iter()
            .all(|card| card.asset_id != c.asset_id)
    );

    // Resume derived processing; outbox drains, documents become fresh.
    let generation_before_resume = admin.server_info().expect("server info").index_generation;
    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume derived");
    wait_index_ready(&workspace.library, 3);
    wait_search_coverage(&mut admin, 3);
    let generation_after_resume = admin.server_info().expect("server info").index_generation;
    assert!(generation_after_resume > generation_before_resume);
    let after_resume = search(
        &mut data,
        Some("新标题"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("after resume");
    assert_eq!(search_ids(&after_resume), vec![a.asset_id.clone()]);
    assert_eq!(after_resume.retrieval.coverage.lexical_indexed, 3);
    assert_eq!(
        after_resume.items[0].processing.search_index,
        shiori_api::ProcessingState::Ready
    );

    // Search/facets do not create revisions, events or audit rows.
    let before_revision: i64 = {
        let db = open_db(&workspace.library);
        db.query_row(
            "SELECT metadata_revision FROM assets WHERE asset_id = ?1",
            rusqlite::params![a.asset_id],
            |row| row.get(0),
        )
        .unwrap()
    };
    let before_events: i64 = {
        let db = open_db(&workspace.library);
        count(&db, "SELECT COALESCE(MAX(seq), 0) FROM events")
    };
    let before_audit: i64 = {
        let db = open_db(&workspace.library);
        count(&db, "SELECT COUNT(*) FROM audit_events")
    };
    for _ in 0..2 {
        let _ = search(
            &mut data,
            Some("向上爆发"),
            target_filters(),
            None,
            None,
            None,
        )
        .expect("read query");
        let _ = data
            .facets_list(&FacetsListParams {
                filters: None,
                fields: None,
            })
            .expect("read facets");
    }
    {
        let db = open_db(&workspace.library);
        let after_revision: i64 = db
            .query_row(
                "SELECT metadata_revision FROM assets WHERE asset_id = ?1",
                rusqlite::params![a.asset_id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(after_revision, before_revision);
        assert_eq!(
            count(&db, "SELECT COALESCE(MAX(seq), 0) FROM events"),
            before_events
        );
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM audit_events"),
            before_audit
        );
    }

    // Clear derived directory and index rows: authority fallback still works,
    // then the worker rebuilds the index. The worker may race with the first
    // query, so accept either the missing state or an already-rebuilt index.
    let generation_before_rebuild = admin.server_info().unwrap().index_generation;
    fs::remove_dir_all(workspace.library.join("derived")).expect("remove derived dir");
    {
        let db = open_db(&workspace.library);
        db.execute("DELETE FROM search_documents", []).unwrap();
    }
    let missing_index = search(
        &mut data,
        Some("新标题"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("fallback after index clear");
    assert_eq!(search_ids(&missing_index), vec![a.asset_id.clone()]);
    if missing_index.retrieval.coverage.lexical_indexed == 0 {
        assert_eq!(
            missing_index.items[0].processing.search_index,
            shiori_api::ProcessingState::Missing
        );
    } else {
        assert_eq!(missing_index.retrieval.coverage.lexical_indexed, 3);
        assert_eq!(
            missing_index.items[0].processing.search_index,
            shiori_api::ProcessingState::Ready
        );
    }
    wait_index_ready(&workspace.library, 3);
    wait_until(Duration::from_secs(5), || {
        admin
            .server_info()
            .map(|info| info.index_generation > generation_before_rebuild)
            .unwrap_or(false)
    });
    let rebuilt = search(
        &mut data,
        Some("新标题"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("after rebuild");
    assert_eq!(rebuilt.retrieval.coverage.lexical_indexed, 3);
    assert_eq!(
        rebuilt.items[0].processing.search_index,
        shiori_api::ProcessingState::Ready
    );

    proc.stop();
}

#[test]
fn derived_pause_backlog_replay_is_idempotent_and_generation_monotonic() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_samples(&mut admin, &workspace);
    wait_index_ready(&workspace.library, 4);
    let a = assets[&SampleCode::A].clone();
    let generation0 = admin.server_info().unwrap().index_generation;

    admin.admin_maintenance_pause_derived(None).expect("pause");
    admin
        .assets_update_metadata(
            &UpdateMetadataParams {
                approval_id: None,
                dry_run: None,
                items: vec![UpdateMetadataItem {
                    asset_id: a.asset_id.clone(),
                    expected_metadata_revision: 1,
                    expected_version: None,
                    patch: MetadataPatch {
                        title: Some("暂停更新".to_string()),
                        ..MetadataPatch::default()
                    },
                    mode: None,
                }],
                atomic: None,
            },
            None,
        )
        .expect("update while paused");
    std::thread::sleep(Duration::from_millis(200));
    {
        let db = open_db(&workspace.library);
        assert!(
            count(
                &db,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL"
            ) >= 1
        );
        let (title, revision): (String, i64) = db
            .query_row(
                "SELECT title, metadata_revision FROM search_documents WHERE asset_id = ?1",
                rusqlite::params![a.asset_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(title, "向上爆发");
        assert_eq!(revision, 1);
        // Duplicate pending outbox entries represent a replayed index update.
        let now = shiori_core::storage::time::now_rfc3339();
        db.execute(
            "INSERT INTO outbox(kind, payload_json, created_at) VALUES ('derived.metadata_stats', ?1, ?2)",
            rusqlite::params![
                json!({"asset_id": a.asset_id, "metadata_revision": 2}).to_string(),
                now
            ],
        )
        .unwrap();
    }
    admin
        .admin_maintenance_resume_derived(None)
        .expect("resume");
    wait_index_ready(&workspace.library, 4);
    wait_until(Duration::from_secs(5), || {
        let db = open_db(&workspace.library);
        db.query_row(
            "SELECT title, metadata_revision FROM search_documents WHERE asset_id = ?1",
            rusqlite::params![a.asset_id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )
        .map(|(title, revision)| title == "暂停更新" && revision == 2)
        .unwrap_or(false)
    });
    {
        let db = open_db(&workspace.library);
        assert_eq!(count(&db, "SELECT COUNT(*) FROM search_documents"), 4);
        assert_eq!(
            count(
                &db,
                &format!(
                    "SELECT COUNT(*) FROM search_documents WHERE asset_id = '{}'",
                    a.asset_id
                )
            ),
            1
        );
    }
    let generation1 = admin.server_info().unwrap().index_generation;
    assert!(generation1 > generation0);

    let generation2 = admin.server_info().unwrap().index_generation;
    assert!(generation2 >= generation1);
    proc.stop();
}

#[test]
fn search_permissions_revoked_session_and_admin_access() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_samples(&mut admin, &workspace);
    wait_index_ready(&workspace.library, 4);
    let session = issue_session(&mut admin, "perm-ro", CapabilityTier::ReadOnly);
    let mut data = ApiClient::connect_data(&workspace.runtime, &session.token).expect("data");

    let result = search(
        &mut data,
        Some("向上爆发"),
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("ro search");
    assert!(!result.items.is_empty());
    let facets = data
        .facets_list(&FacetsListParams {
            filters: None,
            fields: None,
        })
        .expect("ro facets");
    assert_eq!(facets.fields.len(), 12);

    // Admin channel can run read-only search/facets without audit side effects.
    let audit_before = {
        let db = open_db(&workspace.library);
        count(&db, "SELECT COUNT(*) FROM audit_events")
    };
    let admin_search = search(
        &mut admin,
        Some("向上爆发"),
        SearchFilters::default(),
        Some(2),
        None,
        None,
    )
    .expect("admin search");
    assert_eq!(admin_search.items.len(), 2);
    let _ = admin
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec!["asset_class".to_string()]),
        })
        .expect("admin facets");
    {
        let db = open_db(&workspace.library);
        assert_eq!(
            count(&db, "SELECT COUNT(*) FROM audit_events"),
            audit_before,
            "read-only queries must not append audit rows"
        );
    }

    // Trashed assets disappear immediately from search/facets.
    let d = assets[&SampleCode::D].clone();
    admin
        .assets_trash(
            &TrashParams {
                approval_id: None,
                dry_run: None,
                items: vec![shiori_api::LifecycleItemRequest {
                    asset_id: d.asset_id.clone(),
                    expected_version: None,
                    placement: None,
                }],
            },
            None,
        )
        .expect("trash D");
    let after_trash = search(
        &mut data,
        None,
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("search after trash");
    assert!(
        after_trash
            .items
            .iter()
            .all(|card| card.asset_id != d.asset_id)
    );
    let facets_after = data
        .facets_list(&FacetsListParams {
            filters: None,
            fields: Some(vec!["asset_class".to_string()]),
        })
        .expect("facets after trash");
    let static_count = facets_after.fields[0]
        .values
        .iter()
        .find(|value| value.value == "static_image")
        .map(|value| value.count)
        .unwrap_or(0);
    assert_eq!(static_count, 0);

    // Revoked session fails immediately.
    admin
        .admin_session_revoke(
            &shiori_api::RevokeSessionParams {
                session_id: session.session.session_id.clone(),
            },
            None,
        )
        .expect("revoke");
    let revoked = expect_api_error(search(
        &mut data,
        Some("向上爆发"),
        SearchFilters::default(),
        None,
        None,
        None,
    ));
    assert_eq!(revoked.code, ErrorCode::Unauthenticated);
    assert_eq!(
        revoked.details.get("reason").and_then(Value::as_str),
        Some("session_revoked")
    );
    let revoked_facets = expect_api_error(data.facets_list(&FacetsListParams::default()));
    assert_eq!(revoked_facets.code, ErrorCode::Unauthenticated);

    proc.stop();
}

fn encode_png_for_search(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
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

fn write_png_for_search(root: &Path, relative: &str, width: u32, height: u32) -> String {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            rgba.extend_from_slice(&[
                ((x * 3 + y) % 251) as u8,
                ((x + y * 5) % 251) as u8,
                ((x * 7 + y * 11) % 251) as u8,
                255,
            ]);
        }
    }
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, encode_png_for_search(width, height, &rgba)).unwrap();
    shiori_core::process::auth::sha256_hex(&rgba)
}

#[test]
fn opaque_sample_d_alpha_and_transparent_filters() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_samples(&mut admin, &workspace);
    wait_index_ready(&workspace.library, 4);
    let d_id = assets.get(&SampleCode::D).unwrap().asset_id.clone();

    let d_only = search(
        &mut admin,
        None,
        SearchFilters {
            transparent: Some(false),
            has_alpha_channel: Some(true),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("opaque alpha search");
    assert_eq!(search_ids(&d_only), vec![d_id.clone()]);
    let card = &d_only.items[0];
    assert!(card.facts.has_alpha_channel);
    assert_eq!(card.facts.transparent_pixel_count, 0);
    assert!(card.facts.is_fully_opaque);
    assert_eq!(card.facts.source_width, 64);
    assert_eq!(card.facts.source_height, 64);
    assert_eq!(card.facts.cell_width, Some(64));
    assert_eq!(card.facts.cell_height, Some(64));
    assert!(
        card.reasons
            .iter()
            .any(|reason| reason.field == "transparent" && reason.detail.contains("no transparent"))
    );

    let transparent_false = search(
        &mut admin,
        None,
        SearchFilters {
            transparent: Some(false),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("transparent=false search");
    assert_eq!(search_ids(&transparent_false), vec![d_id.clone()]);

    let transparent_true = search(
        &mut admin,
        None,
        SearchFilters {
            transparent: Some(true),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("transparent=true search");
    let transparent_ids: Vec<String> = search_ids(&transparent_true);
    assert!(!transparent_ids.contains(&d_id));
    let mut expected_transparent: Vec<String> = [SampleCode::A, SampleCode::B, SampleCode::C]
        .iter()
        .map(|code| assets.get(code).unwrap().asset_id.clone())
        .collect();
    expected_transparent.sort();
    assert_eq!(transparent_ids, expected_transparent);

    let alpha_true = search(
        &mut admin,
        None,
        SearchFilters {
            has_alpha_channel: Some(true),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("alpha search");
    assert_eq!(alpha_true.items.len(), 4);
    assert!(alpha_true.items.iter().any(|card| card.asset_id == d_id));

    proc.stop();
}

#[test]
fn swapped_source_and_cell_dimensions_with_unknown_cell_exclusion() {
    let workspace = make_workspace();
    write_png_for_search(&workspace.samples_root, "swap/wide.png", 128, 64);
    write_png_for_search(&workspace.samples_root, "swap/tall.png", 64, 128);
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);

    let grid_item = |source: &str, cell: [u32; 2], title: &str| ImportManifestItem {
        source: source.to_string(),
        files: None,
        metadata: Some(MetadataFields {
            title: Some(title.to_string()),
            ..MetadataFields::default()
        }),
        frame_structure: Some(FrameStructureSpec {
            mode: FrameStructureMode::Grid,
            grid: Some(GridSpec {
                columns: 2,
                rows: 2,
                origin: [0, 0],
                cell,
                gap: [0, 0],
                order: FrameOrder::RowMajor,
            }),
            empty_keys: None,
            frames: None,
            sequences: Some(vec![SequenceSpec {
                name: "default".to_string(),
                frames: vec![
                    "f00".to_string(),
                    "f01".to_string(),
                    "f02".to_string(),
                    "f03".to_string(),
                ],
                fps: Some(12.0),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            }]),
        }),
        placement: None,
    };
    let mixed_item = ImportManifestItem {
        source: "swap/wide.png".to_string(),
        files: None,
        metadata: Some(MetadataFields {
            title: Some("mixed".to_string()),
            ..MetadataFields::default()
        }),
        frame_structure: Some(FrameStructureSpec {
            mode: FrameStructureMode::Explicit,
            grid: None,
            empty_keys: None,
            frames: Some(vec![
                FrameSpec {
                    key: "e0".to_string(),
                    source_file: Some(FileRole::Primary),
                    source_file_ordinal: None,
                    rect: Some(Rect {
                        x: 0,
                        y: 0,
                        width: 4,
                        height: 4,
                    }),
                    rotated: None,
                    trim: None,
                    source_size: None,
                    pivot: None,
                    empty: None,
                },
                FrameSpec {
                    key: "e1".to_string(),
                    source_file: Some(FileRole::Primary),
                    source_file_ordinal: None,
                    rect: Some(Rect {
                        x: 8,
                        y: 0,
                        width: 8,
                        height: 8,
                    }),
                    rotated: None,
                    trim: None,
                    source_size: None,
                    pivot: None,
                    empty: None,
                },
            ]),
            sequences: Some(vec![SequenceSpec {
                name: "default".to_string(),
                frames: vec!["e0".to_string(), "e1".to_string()],
                fps: Some(12.0),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            }]),
        }),
        placement: None,
    };
    let manifest = ImportManifest {
        items: vec![
            grid_item("swap/wide.png", [64, 32], "wide"),
            grid_item("swap/tall.png", [32, 64], "tall"),
            mixed_item,
        ],
    };
    let (_job, imported) = import_manifest(&mut admin, &root_id, manifest);
    assert_eq!(imported.len(), 3);
    let wide = imported[0].asset_id.clone();
    let tall = imported[1].asset_id.clone();
    let mixed = imported[2].asset_id.clone();
    wait_index_ready(&workspace.library, 3);

    let ids = |client: &mut ApiClient, filters: SearchFilters| -> Vec<String> {
        let result = search(client, None, filters, Some(50), None, None).expect("swap search");
        let mut ids = search_ids(&result);
        ids.sort();
        ids
    };
    let sorted = |mut values: Vec<String>| {
        values.sort();
        values
    };

    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                width: Some(128),
                height: Some(64),
                ..SearchFilters::default()
            }
        ),
        sorted(vec![wide.clone(), mixed.clone()])
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                width: Some(64),
                height: Some(128),
                ..SearchFilters::default()
            }
        ),
        vec![tall.clone()]
    );
    assert!(
        ids(
            &mut admin,
            SearchFilters {
                width: Some(128),
                height: Some(128),
                ..SearchFilters::default()
            }
        )
        .is_empty()
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                cell_size: Some(Size {
                    width: 64,
                    height: 32,
                }),
                ..SearchFilters::default()
            }
        ),
        vec![wide.clone()]
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                cell_size: Some(Size {
                    width: 32,
                    height: 64,
                }),
                ..SearchFilters::default()
            }
        ),
        vec![tall.clone()]
    );
    // Swapped combinations must not match each other.
    assert!(
        ids(
            &mut admin,
            SearchFilters {
                width: Some(64),
                height: Some(128),
                cell_size: Some(Size {
                    width: 64,
                    height: 32,
                }),
                ..SearchFilters::default()
            }
        )
        .is_empty()
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                width: Some(64),
                height: Some(128),
                cell_size: Some(Size {
                    width: 32,
                    height: 64,
                }),
                ..SearchFilters::default()
            }
        ),
        vec![tall.clone()]
    );
    // Different cell size and heterogeneous/unknown cell size are excluded.
    assert!(
        ids(
            &mut admin,
            SearchFilters {
                cell_size: Some(Size {
                    width: 64,
                    height: 64,
                }),
                ..SearchFilters::default()
            }
        )
        .is_empty()
    );
    assert!(
        ids(
            &mut admin,
            SearchFilters {
                cell_size: Some(Size {
                    width: 128,
                    height: 64,
                }),
                ..SearchFilters::default()
            }
        )
        .is_empty()
    );

    let all = search(
        &mut admin,
        None,
        SearchFilters::default(),
        Some(50),
        None,
        None,
    )
    .expect("all");
    let wide_card = all.items.iter().find(|card| card.asset_id == wide).unwrap();
    assert_eq!(wide_card.facts.source_width, 128);
    assert_eq!(wide_card.facts.source_height, 64);
    assert_eq!(wide_card.facts.cell_width, Some(64));
    assert_eq!(wide_card.facts.cell_height, Some(32));
    let tall_card = all.items.iter().find(|card| card.asset_id == tall).unwrap();
    assert_eq!(tall_card.facts.source_width, 64);
    assert_eq!(tall_card.facts.source_height, 128);
    assert_eq!(tall_card.facts.cell_width, Some(32));
    assert_eq!(tall_card.facts.cell_height, Some(64));
    let mixed_card = all
        .items
        .iter()
        .find(|card| card.asset_id == mixed)
        .unwrap();
    assert_eq!(mixed_card.facts.source_width, 128);
    assert_eq!(mixed_card.facts.source_height, 64);
    assert_eq!(mixed_card.facts.cell_width, None);
    assert_eq!(mixed_card.facts.cell_height, None);

    proc.stop();
}

#[test]
fn frame_level_search_excludes_confirmed_empty_slots() {
    let workspace = make_workspace();
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let assets = import_samples(&mut admin, &workspace);
    wait_search_coverage(&mut admin, 4);
    let result = admin
        .assets_search(&SearchParams {
            query: Some("fade frame 向上爆发".to_string()),
            result_level: Some(shiori_api::SearchResultLevel::Frame),
            limit: Some(50),
            ..SearchParams::default()
        })
        .expect("frame-level search");
    let b = &assets[&SampleCode::B];
    assert!(
        result
            .items
            .iter()
            .all(|card| card.frame_key.as_deref() != Some("f07")),
        "confirmed empty slot f07 must not be returned as a search frame: {:?}",
        result
            .items
            .iter()
            .map(|card| card.frame_key.clone())
            .collect::<Vec<_>>()
    );
    let b_cards: Vec<&shiori_api::SearchCard> = result
        .items
        .iter()
        .filter(|card| card.asset_id == b.asset_id)
        .collect();
    assert!(!b_cards.is_empty());
    assert!(
        b_cards
            .iter()
            .any(|card| card.frame_key.as_deref() == Some("f06"))
    );
    proc.stop();
}

#[test]
fn explicit_and_files_modes_match_positive_hard_filters() {
    let workspace = make_workspace();
    write_png_for_search(&workspace.samples_root, "modes/explicit.png", 48, 16);
    write_png_for_search(&workspace.samples_root, "modes/files_a.png", 8, 8);
    write_png_for_search(&workspace.samples_root, "modes/files_b.png", 8, 8);
    let (proc, mut admin) = CoreProc::start(&workspace.library, &workspace.runtime, &workspace.log);
    let root_id = add_root(&mut admin, &workspace.samples_root);

    let explicit_item = ImportManifestItem {
        source: "modes/explicit.png".to_string(),
        files: None,
        metadata: Some(MetadataFields {
            title: Some("explicit slots".to_string()),
            ..MetadataFields::default()
        }),
        frame_structure: Some(FrameStructureSpec {
            mode: FrameStructureMode::Explicit,
            grid: None,
            empty_keys: None,
            frames: Some(vec![
                FrameSpec {
                    key: "e0".to_string(),
                    source_file: Some(FileRole::Primary),
                    source_file_ordinal: None,
                    rect: Some(Rect {
                        x: 0,
                        y: 0,
                        width: 16,
                        height: 16,
                    }),
                    rotated: None,
                    trim: None,
                    source_size: None,
                    pivot: None,
                    empty: None,
                },
                FrameSpec {
                    key: "e1".to_string(),
                    source_file: Some(FileRole::Primary),
                    source_file_ordinal: None,
                    rect: Some(Rect {
                        x: 16,
                        y: 0,
                        width: 16,
                        height: 16,
                    }),
                    rotated: None,
                    trim: None,
                    source_size: None,
                    pivot: None,
                    empty: None,
                },
                FrameSpec {
                    key: "e2".to_string(),
                    source_file: Some(FileRole::Primary),
                    source_file_ordinal: None,
                    rect: Some(Rect {
                        x: 32,
                        y: 0,
                        width: 16,
                        height: 16,
                    }),
                    rotated: None,
                    trim: None,
                    source_size: None,
                    pivot: None,
                    empty: None,
                },
            ]),
            sequences: Some(vec![SequenceSpec {
                name: "default".to_string(),
                frames: vec!["e0".to_string(), "e1".to_string(), "e2".to_string()],
                fps: Some(12.0),
                frame_durations_ms: None,
                loop_play: false,
                pivot: None,
            }]),
        }),
        placement: None,
    };
    let files_item = ImportManifestItem {
        source: "modes/files_a.png".to_string(),
        files: Some(vec![shiori_api::FileSpec {
            role: FileRole::Attachment,
            source: "modes/files_b.png".to_string(),
            name: Some("files_b.png".to_string()),
        }]),
        metadata: Some(MetadataFields {
            title: Some("files slots".to_string()),
            ..MetadataFields::default()
        }),
        frame_structure: Some(FrameStructureSpec {
            mode: FrameStructureMode::Files,
            grid: None,
            empty_keys: None,
            frames: Some(vec![
                FrameSpec {
                    key: "k0".to_string(),
                    source_file: Some(FileRole::Primary),
                    source_file_ordinal: None,
                    rect: None,
                    rotated: None,
                    trim: None,
                    source_size: None,
                    pivot: None,
                    empty: None,
                },
                FrameSpec {
                    key: "k1".to_string(),
                    source_file: Some(FileRole::Attachment),
                    source_file_ordinal: None,
                    rect: None,
                    rotated: None,
                    trim: None,
                    source_size: None,
                    pivot: None,
                    empty: None,
                },
            ]),
            sequences: Some(vec![SequenceSpec {
                name: "default".to_string(),
                frames: vec!["k0".to_string(), "k1".to_string()],
                fps: Some(8.0),
                frame_durations_ms: None,
                loop_play: true,
                pivot: None,
            }]),
        }),
        placement: None,
    };
    let manifest = ImportManifest {
        items: vec![
            explicit_item,
            files_item,
            samples::sample_manifest_item(SampleCode::A),
            samples::sample_manifest_item(SampleCode::D),
        ],
    };
    let (_job, imported) = import_manifest(&mut admin, &root_id, manifest);
    assert_eq!(imported.len(), 4);
    let explicit_id = imported[0].asset_id.clone();
    let files_id = imported[1].asset_id.clone();
    let grid_id = imported[2].asset_id.clone();
    let single_id = imported[3].asset_id.clone();
    wait_index_ready(&workspace.library, 4);

    let ids = |client: &mut ApiClient, filters: SearchFilters| -> Vec<String> {
        let result = search(client, None, filters, Some(50), None, None).expect("mode search");
        let mut ids = search_ids(&result);
        ids.sort();
        ids
    };
    let sorted = |mut values: Vec<String>| {
        values.sort();
        values
    };

    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                frame_structure_mode: Some(FrameStructureMode::Explicit),
                ..SearchFilters::default()
            }
        ),
        vec![explicit_id.clone()]
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                frame_structure_mode: Some(FrameStructureMode::Files),
                ..SearchFilters::default()
            }
        ),
        vec![files_id.clone()]
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                frame_structure_mode: Some(FrameStructureMode::Grid),
                ..SearchFilters::default()
            }
        ),
        vec![grid_id.clone()]
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                frame_structure_mode: Some(FrameStructureMode::Single),
                ..SearchFilters::default()
            }
        ),
        vec![single_id.clone()]
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                slot_count: Some(3),
                ..SearchFilters::default()
            }
        ),
        vec![explicit_id.clone()]
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                slot_count: Some(2),
                ..SearchFilters::default()
            }
        ),
        vec![files_id.clone()]
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                cell_size: Some(Size {
                    width: 16,
                    height: 16,
                }),
                ..SearchFilters::default()
            }
        ),
        vec![explicit_id.clone()]
    );
    assert_eq!(
        ids(
            &mut admin,
            SearchFilters {
                cell_size: Some(Size {
                    width: 8,
                    height: 8,
                }),
                ..SearchFilters::default()
            }
        ),
        vec![files_id.clone()]
    );
    let explicit_combined = search(
        &mut admin,
        None,
        SearchFilters {
            frame_structure_mode: Some(FrameStructureMode::Explicit),
            slot_count: Some(3),
            cell_size: Some(Size {
                width: 16,
                height: 16,
            }),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("explicit combined search");
    assert_eq!(search_ids(&explicit_combined), vec![explicit_id.clone()]);
    let explicit_card = &explicit_combined.items[0];
    assert_eq!(
        explicit_card.facts.frame_structure_mode,
        FrameStructureMode::Explicit
    );
    assert_eq!(explicit_card.facts.slot_count, 3);
    assert_eq!(explicit_card.facts.cell_width, Some(16));
    assert_eq!(explicit_card.facts.cell_height, Some(16));
    for field in ["frame_structure_mode", "slot_count", "cell_size"] {
        assert!(
            explicit_card
                .reasons
                .iter()
                .any(|reason| reason.field == field),
            "missing filter reason {field}: {:?}",
            explicit_card.reasons
        );
    }
    let files_combined = search(
        &mut admin,
        None,
        SearchFilters {
            frame_structure_mode: Some(FrameStructureMode::Files),
            slot_count: Some(2),
            cell_size: Some(Size {
                width: 8,
                height: 8,
            }),
            ..SearchFilters::default()
        },
        Some(50),
        None,
        None,
    )
    .expect("files combined search");
    assert_eq!(search_ids(&files_combined), vec![files_id.clone()]);
    let files_card = &files_combined.items[0];
    assert_eq!(
        files_card.facts.frame_structure_mode,
        FrameStructureMode::Files
    );
    assert_eq!(files_card.facts.slot_count, 2);
    assert_eq!(files_card.facts.cell_width, Some(8));
    assert_eq!(files_card.facts.cell_height, Some(8));
    for field in ["frame_structure_mode", "slot_count", "cell_size"] {
        assert!(
            files_card
                .reasons
                .iter()
                .any(|reason| reason.field == field),
            "missing filter reason {field}: {:?}",
            files_card.reasons
        );
    }
    // Mismatched combinations must not match either positive asset.
    assert!(
        ids(
            &mut admin,
            SearchFilters {
                frame_structure_mode: Some(FrameStructureMode::Explicit),
                slot_count: Some(2),
                ..SearchFilters::default()
            }
        )
        .is_empty()
    );
    assert!(
        ids(
            &mut admin,
            SearchFilters {
                frame_structure_mode: Some(FrameStructureMode::Explicit),
                cell_size: Some(Size {
                    width: 8,
                    height: 8,
                }),
                ..SearchFilters::default()
            }
        )
        .is_empty()
    );
    assert!(
        ids(
            &mut admin,
            SearchFilters {
                frame_structure_mode: Some(FrameStructureMode::Files),
                slot_count: Some(3),
                ..SearchFilters::default()
            }
        )
        .is_empty()
    );
    assert!(
        ids(
            &mut admin,
            SearchFilters {
                frame_structure_mode: Some(FrameStructureMode::Files),
                cell_size: Some(Size {
                    width: 16,
                    height: 16,
                }),
                ..SearchFilters::default()
            }
        )
        .is_empty()
    );
    assert_eq!(
        sorted(ids(
            &mut admin,
            SearchFilters {
                slot_count: Some(3),
                cell_size: Some(Size {
                    width: 16,
                    height: 16,
                }),
                ..SearchFilters::default()
            }
        )),
        vec![explicit_id]
    );

    proc.stop();
}
