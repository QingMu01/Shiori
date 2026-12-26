//! Preview thumbnail variants (`previews.read(max_size)` and search preview
//! `max_size`): deterministic downsampling, committed thumbnail cache rows and
//! unchanged manifests/permissions.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;
use rusqlite::{Connection, OptionalExtension, params};
use shiori_api::{
    AccessCollectionScope, AccessEffect, AccessFieldScope, AccessResourceScope,
    AccessRuleSetParams, AddImportRootParams, ApiClient, CapabilityTier, ClientError, ErrorCode,
    GetJobParams, ImportCommitParams, ImportManifest, ImportPlanParams, IssueSessionParams,
    JobResult, JobStatus, PreviewBackground, PreviewKind, PreviewReadParams, PreviewsGetParams,
    PrincipalKind, PrincipalRef, RebuildIndexParams, RebuildIndexScope, SearchFilters,
    SearchParams, SearchPreviewRequest, SearchResultLevel,
};
use shiori_core::process::auth::sha256_hex;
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

struct Workspace {
    _tmp: TempDir,
    library: PathBuf,
    runtime: PathBuf,
    samples_root: PathBuf,
    root_id: Option<String>,
    proc: Option<CoreProc>,
    admin: ApiClient,
}

impl Workspace {
    fn start() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let library = tmp.path().join("library");
        let runtime = tmp.path().join("runtime");
        let log = tmp.path().join("core.log");
        let samples_root = tmp.path().join("samples");
        samples::write_sample_tree(&samples_root).expect("write samples");
        let (proc, admin) = CoreProc::start(&library, &runtime, &log);
        Self {
            _tmp: tmp,
            library,
            runtime,
            samples_root,
            root_id: None,
            proc: Some(proc),
            admin,
        }
    }

    fn open_db(&self) -> Connection {
        let conn = Connection::open(self.library.join("catalog.db")).expect("open catalog");
        conn.busy_timeout(Duration::from_secs(5))
            .expect("busy timeout");
        conn
    }

    fn add_root(&mut self) -> String {
        if let Some(root_id) = &self.root_id {
            return root_id.clone();
        }
        let root_id = self
            .admin
            .admin_import_root_add(
                &AddImportRootParams {
                    path: self.samples_root.to_string_lossy().into_owned(),
                    label: Some("samples".to_string()),
                },
                None,
            )
            .expect("add import root")
            .root
            .root_id;
        self.root_id = Some(root_id.clone());
        root_id
    }

    fn import_sample(&mut self, code: SampleCode) -> (String, String) {
        let root_id = self.add_root();
        let plan = self
            .admin
            .assets_import_plan(
                &ImportPlanParams {
                    root_id: Some(root_id),
                    upload_id: None,
                    manifest: ImportManifest {
                        items: vec![samples::sample_manifest_item(code)],
                    },
                    preview_options: None,
                },
                None,
            )
            .expect("plan import");
        let commit = self
            .admin
            .assets_import_commit(
                &ImportCommitParams {
                    draft_id: plan.draft_id,
                },
                None,
            )
            .expect("commit import");
        let deadline = Instant::now() + Duration::from_secs(20);
        let job = loop {
            let job = self
                .admin
                .jobs_get(&GetJobParams {
                    job_id: commit.job_id.clone(),
                })
                .expect("jobs.get");
            if job.status.is_terminal() {
                break job;
            }
            assert!(Instant::now() < deadline, "job timeout: {job:?}");
            std::thread::sleep(Duration::from_millis(25));
        };
        assert_eq!(job.status, JobStatus::Succeeded, "{job:?}");
        match job.result.expect("job result") {
            JobResult::ImportCommit(result) => {
                let item = result.items.into_iter().next().expect("item");
                (
                    item.asset_id.expect("asset id"),
                    item.version_id.expect("version id"),
                )
            }
            other => panic!("unexpected result {other:?}"),
        }
    }

    fn wait_derived_ready(&self, version_id: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let conn = self.open_db();
            let pending: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
                    [],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            let ready: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM derived_outputs
                     WHERE version_id = ?1 AND output_kind = 'preview'
                       AND content_sha256 != ''",
                    params![version_id],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            if pending == 0 && ready > 0 {
                return;
            }
            assert!(Instant::now() < deadline, "derived data not ready");
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn stop(&mut self) {
        if let Some(proc) = self.proc.take() {
            proc.stop();
        }
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if let Some(proc) = self.proc.take() {
            proc.stop();
        }
    }
}

fn png_dimensions(bytes: &[u8]) -> (u32, u32) {
    assert!(bytes.len() >= 24, "PNG too short");
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "PNG signature");
    assert_eq!(&bytes[12..16], b"IHDR", "first chunk is IHDR");
    let width = u32::from_be_bytes(bytes[16..20].try_into().expect("width bytes"));
    let height = u32::from_be_bytes(bytes[20..24].try_into().expect("height bytes"));
    (width, height)
}

fn expected_thumbnail_dims(width: u32, height: u32, max_size: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= max_size {
        return (width, height);
    }
    let scaled =
        |dim: u32| -> u32 { ((dim as u64 * max_size as u64) / longest as u64).max(1) as u32 };
    if width >= height {
        (max_size, scaled(height))
    } else {
        (scaled(width), max_size)
    }
}

fn decode_base64(text: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .expect("base64 decode")
}

fn thumb_key(preview_id: &str, max_size: u32) -> String {
    format!("thumb_{preview_id}_{max_size}")
}

fn thumb_relative_path(preview_id: &str, max_size: u32) -> String {
    format!("derived/previews/thumbs/{preview_id}_{max_size}.png")
}

fn thumb_row(
    conn: &Connection,
    preview_id: &str,
    max_size: u32,
) -> Option<(String, String, String, String)> {
    conn.query_row(
        "SELECT output_kind, relative_path, content_sha256, generated_at
         FROM derived_outputs WHERE cache_key = ?1",
        params![thumb_key(preview_id, max_size)],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )
    .optional()
    .expect("thumb index lookup")
}

#[test]
fn previews_read_max_size_downscales_deterministically_and_caches_thumbs() {
    let mut ws = Workspace::start();
    let (asset_id, version_id) = ws.import_sample(SampleCode::A);
    ws.wait_derived_ready(&version_id);

    let manifest = ws
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::ContactSheet,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Checkerboard),
            columns: Some(4),
        })
        .expect("previews.get");
    let preview_id = manifest.preview_id.clone();
    let full = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: preview_id.clone(),
            max_size: None,
        })
        .expect("full read");
    let full_bytes = decode_base64(&full.data_base64);
    assert_eq!(
        png_dimensions(&full_bytes),
        (manifest.width, manifest.height)
    );
    assert!(
        manifest.width.max(manifest.height) > 128,
        "fixture must exceed the thumbnail size: {manifest:?}"
    );

    // Out-of-range values are rejected before any preview work.
    for invalid in [0u32, 15, 2049] {
        let error = expect_api_error(ws.admin.previews_read(&PreviewReadParams {
            preview_id: preview_id.clone(),
            max_size: Some(invalid),
        }));
        assert_eq!(error.code, ErrorCode::InvalidRequest, "{error:?}");
        assert_eq!(error.details["field"], serde_json::json!("max_size"));
        assert_eq!(error.details["reason"], serde_json::json!("out_of_range"));
    }

    // A cap larger than the full preview returns the original bytes unchanged
    // and creates no thumbnail artifact.
    let no_upscale = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: preview_id.clone(),
            max_size: Some(2048),
        })
        .expect("no upscale read");
    let no_upscale_bytes = decode_base64(&no_upscale.data_base64);
    assert_eq!(no_upscale_bytes, full_bytes);
    assert_eq!(no_upscale.image_sha256, full.image_sha256);
    assert_eq!(no_upscale.preview, manifest);
    assert!(thumb_row(&ws.open_db(), &preview_id, 2048).is_none());
    assert!(
        !ws.library
            .join(thumb_relative_path(&preview_id, 2048))
            .exists()
    );

    let first = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: preview_id.clone(),
            max_size: Some(128),
        })
        .expect("thumbnail read");
    let thumb_bytes = decode_base64(&first.data_base64);
    assert_eq!(first.preview, manifest, "manifest stays the full preview");
    assert_eq!(first.preview.preview_id, preview_id);
    assert_eq!(first.byte_length as usize, thumb_bytes.len());
    assert_eq!(first.image_sha256, sha256_hex(&thumb_bytes));
    let expected = expected_thumbnail_dims(manifest.width, manifest.height, 128);
    assert_eq!(png_dimensions(&thumb_bytes), expected);
    assert_eq!(expected.0.max(expected.1), 128);
    assert_ne!(first.image_sha256, full.image_sha256);
    assert!(
        thumb_bytes.len() < full_bytes.len(),
        "thumbnail should be smaller than the full PNG"
    );

    let thumb_path = ws.library.join(thumb_relative_path(&preview_id, 128));
    assert!(thumb_path.is_file(), "committed thumbnail cache file");
    let (output_kind, relative_path, content_sha, _) =
        thumb_row(&ws.open_db(), &preview_id, 128).expect("thumb derived_outputs row");
    assert_eq!(output_kind, "preview_thumbnail");
    assert_eq!(relative_path, thumb_relative_path(&preview_id, 128));
    assert_eq!(content_sha, first.image_sha256);
    // The full cache file and index stay untouched by the thumbnail variant.
    let full_cache = ws
        .library
        .join("derived/previews")
        .join(format!("{preview_id}.png"));
    assert_eq!(fs::read(&full_cache).expect("full cache"), full_bytes);
    let (index_sha, index_generated): (String, String) = ws
        .open_db()
        .query_row(
            "SELECT content_sha256, generated_at FROM derived_outputs
             WHERE cache_key = ?1 AND output_kind = 'preview'",
            params![preview_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("preview index row");
    assert_eq!(index_sha, full.image_sha256);
    assert!(!index_generated.is_empty());

    // A cache hit returns identical bytes/hash and does not rewrite the row.
    {
        let conn = ws.open_db();
        conn.execute(
            "UPDATE derived_outputs SET generated_at = ?1 WHERE cache_key = ?2",
            params!["sentinel-thumb-hit", thumb_key(&preview_id, 128)],
        )
        .expect("mark thumbnail generation time");
    }
    let second = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: preview_id.clone(),
            max_size: Some(128),
        })
        .expect("thumbnail cache hit");
    assert_eq!(second.data_base64, first.data_base64);
    assert_eq!(second.image_sha256, first.image_sha256);
    assert_eq!(second.preview, manifest);
    let (_, _, _, generated_at) =
        thumb_row(&ws.open_db(), &preview_id, 128).expect("thumb row after hit");
    assert_eq!(generated_at, "sentinel-thumb-hit");

    // A different cap creates a separate deterministic variant.
    let small = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: preview_id.clone(),
            max_size: Some(64),
        })
        .expect("second thumbnail size");
    let small_bytes = decode_base64(&small.data_base64);
    assert_eq!(
        png_dimensions(&small_bytes),
        expected_thumbnail_dims(manifest.width, manifest.height, 64)
    );
    assert!(
        ws.library
            .join(thumb_relative_path(&preview_id, 64))
            .is_file()
    );
    assert!(thumb_row(&ws.open_db(), &preview_id, 64).is_some());

    ws.stop();
}

#[test]
fn search_preview_max_size_applies_to_inline_and_refs_only_when_requested() {
    let mut ws = Workspace::start();
    let (asset_id, version_id) = ws.import_sample(SampleCode::A);
    ws.wait_derived_ready(&version_id);
    let manifest = ws
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::ContactSheet,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Checkerboard),
            columns: Some(4),
        })
        .expect("manifest");
    let expected = expected_thumbnail_dims(manifest.width, manifest.height, 128);

    let inline_request = SearchParams {
        query: Some(samples::SAMPLE_TITLE.to_string()),
        filters: SearchFilters::default(),
        limit: Some(10),
        cursor: None,
        preview: Some(SearchPreviewRequest {
            kind: PreviewKind::ContactSheet,
            background: Some(PreviewBackground::Checkerboard),
            inline: Some(true),
            columns: Some(4),
            max_size: Some(128),
        }),
        result_level: Some(SearchResultLevel::Asset),
    };
    let result = ws
        .admin
        .assets_search(&inline_request)
        .expect("search inline");
    let card = result
        .items
        .iter()
        .find(|card| card.asset_id == asset_id)
        .expect("sample card");
    let preview_ref = card.preview_ref.as_ref().expect("preview ref");
    assert_eq!(preview_ref.preview_id, manifest.preview_id);
    assert_eq!(preview_ref.max_size, Some(128));
    let inline = card.inline_preview.as_ref().expect("inline preview");
    assert_eq!(inline.preview, manifest);
    assert_eq!(inline.preview.preview_id, manifest.preview_id);
    let inline_bytes = decode_base64(&inline.data_base64);
    assert_eq!(inline.byte_length as usize, inline_bytes.len());
    assert_eq!(inline.image_sha256, sha256_hex(&inline_bytes));
    assert_eq!(png_dimensions(&inline_bytes), expected);
    assert_eq!(expected.0.max(expected.1), 128);
    // Inline payload is the thumbnail, while the full cache/index keeps the
    // complete PNG digest.
    let full = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: manifest.preview_id.clone(),
            max_size: None,
        })
        .expect("full read");
    let full_bytes = decode_base64(&full.data_base64);
    assert_eq!(
        png_dimensions(&full_bytes),
        (manifest.width, manifest.height)
    );
    assert_ne!(inline.image_sha256, full.image_sha256);
    let full_cache = ws
        .library
        .join("derived/previews")
        .join(format!("{}.png", manifest.preview_id));
    assert_eq!(fs::read(&full_cache).expect("full cache"), full_bytes);
    let (index_sha, _): (String, String) = ws
        .open_db()
        .query_row(
            "SELECT content_sha256, generated_at FROM derived_outputs
             WHERE cache_key = ?1 AND output_kind = 'preview'",
            params![manifest.preview_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("preview index row");
    assert_eq!(index_sha, full.image_sha256);

    // Non-inline search only propagates max_size on the preview reference and
    // does not create thumbnail artifacts.
    let non_inline_request = SearchParams {
        query: Some(samples::SAMPLE_TITLE.to_string()),
        filters: SearchFilters::default(),
        limit: Some(10),
        cursor: None,
        preview: Some(SearchPreviewRequest {
            kind: PreviewKind::ContactSheet,
            background: Some(PreviewBackground::Checkerboard),
            inline: None,
            columns: Some(4),
            max_size: Some(256),
        }),
        result_level: Some(SearchResultLevel::Asset),
    };
    let non_inline = ws
        .admin
        .assets_search(&non_inline_request)
        .expect("search non-inline");
    let card = non_inline
        .items
        .iter()
        .find(|card| card.asset_id == asset_id)
        .expect("sample card non-inline");
    let preview_ref = card.preview_ref.as_ref().expect("preview ref non-inline");
    assert_eq!(preview_ref.preview_id, manifest.preview_id);
    assert_eq!(preview_ref.max_size, Some(256));
    assert!(card.inline_preview.is_none());
    assert!(thumb_row(&ws.open_db(), &manifest.preview_id, 256).is_none());
    assert!(
        !ws.library
            .join(thumb_relative_path(&manifest.preview_id, 256))
            .exists()
    );

    // Invalid max_size in a search preview is rejected with a stable field.
    let mut bad_request = inline_request.clone();
    if let Some(preview) = bad_request.preview.as_mut() {
        preview.max_size = Some(15);
    }
    let error = expect_api_error(ws.admin.assets_search(&bad_request));
    assert_eq!(error.code, ErrorCode::InvalidRequest, "{error:?}");
    assert_eq!(error.details["field"], serde_json::json!("max_size"));
    assert_eq!(error.details["reason"], serde_json::json!("out_of_range"));

    ws.stop();
}

#[test]
fn draft_max_size_and_hidden_or_purged_reads_keep_existing_errors() {
    let mut ws = Workspace::start();
    let root_id = ws.add_root();
    let plan = ws
        .admin
        .assets_import_plan(
            &ImportPlanParams {
                root_id: Some(root_id),
                upload_id: None,
                manifest: ImportManifest {
                    items: vec![samples::sample_manifest_item(SampleCode::A)],
                },
                preview_options: None,
            },
            None,
        )
        .expect("plan");
    let draft_preview = plan.items[0]
        .draft
        .as_ref()
        .expect("draft")
        .draft_previews
        .iter()
        .find(|preview| preview.width.max(preview.height) > 128)
        .expect("large draft preview")
        .clone();
    let draft_full = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: draft_preview.preview_id.clone(),
            max_size: None,
        })
        .expect("draft full read");
    let draft_thumb = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: draft_preview.preview_id.clone(),
            max_size: Some(128),
        })
        .expect("draft thumbnail read");
    let draft_bytes = decode_base64(&draft_thumb.data_base64);
    assert_eq!(draft_thumb.preview, draft_preview);
    assert_eq!(draft_thumb.byte_length as usize, draft_bytes.len());
    assert_eq!(draft_thumb.image_sha256, sha256_hex(&draft_bytes));
    assert_eq!(
        png_dimensions(&draft_bytes),
        expected_thumbnail_dims(draft_preview.width, draft_preview.height, 128)
    );
    assert_ne!(draft_thumb.image_sha256, draft_full.image_sha256);
    let draft_again = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: draft_preview.preview_id.clone(),
            max_size: Some(128),
        })
        .expect("draft thumbnail repeat");
    assert_eq!(draft_again.image_sha256, draft_thumb.image_sha256);
    // Draft thumbnails stay in memory only: no committed thumbnail row/file.
    assert!(thumb_row(&ws.open_db(), &draft_preview.preview_id, 128).is_none());
    assert!(
        !ws.library
            .join(thumb_relative_path(&draft_preview.preview_id, 128))
            .exists()
    );

    // Committed preview is cached as admin, then hidden from a denied agent.
    let (asset_id, version_id) = ws.import_sample(SampleCode::A);
    ws.wait_derived_ready(&version_id);
    let manifest = ws
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::ContactSheet,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Checkerboard),
            columns: Some(4),
        })
        .expect("previews.get");
    ws.admin
        .previews_read(&PreviewReadParams {
            preview_id: manifest.preview_id.clone(),
            max_size: Some(128),
        })
        .expect("warm thumbnail cache");
    assert!(
        ws.library
            .join(thumb_relative_path(&manifest.preview_id, 128))
            .is_file()
    );

    let issued = ws
        .admin
        .admin_session_issue(&IssueSessionParams {
            principal: PrincipalRef {
                kind: PrincipalKind::Ai,
                id: "restricted-agent".to_string(),
                display_name: None,
            },
            adapter: "test".to_string(),
            client_name: None,
            tier: Some(CapabilityTier::ReadOnly),
            scope: None,
            ttl_seconds: Some(3600),
            quota: None,
        })
        .expect("issue restricted session");
    let mut restricted =
        ApiClient::connect_data(&ws.runtime, issued.token.clone()).expect("connect restricted");
    ws.admin
        .admin_access_rule_set(
            &AccessRuleSetParams {
                rule_id: None,
                expected_revision: None,
                principal_kind: PrincipalKind::Ai,
                principal_id: "restricted-agent".to_string(),
                effect: AccessEffect::Deny,
                resource_scope: AccessResourceScope::All,
                asset_ids: None,
                placement_prefix: None,
                field_scope: AccessFieldScope::All,
                fields: None,
                collection_scope: AccessCollectionScope::All,
                collection_ids: None,
            },
            None,
        )
        .expect("deny rule");
    let hidden = expect_api_error(restricted.previews_read(&PreviewReadParams {
        preview_id: manifest.preview_id.clone(),
        max_size: Some(128),
    }));
    assert_eq!(hidden.code, ErrorCode::NotFound, "{hidden:?}");

    // Unknown preview ids still return not_found with max_size.
    let unknown = expect_api_error(ws.admin.previews_read(&PreviewReadParams {
        preview_id: format!("pv_{}", "0".repeat(32)),
        max_size: Some(128),
    }));
    assert_eq!(unknown.code, ErrorCode::NotFound);

    // Purged assets stay not_found even when the full/thumbnail caches exist.
    {
        let conn = ws.open_db();
        conn.execute(
            "UPDATE assets SET lifecycle = 'purged' WHERE asset_id = ?1",
            params![asset_id],
        )
        .expect("mark purged");
    }
    let purged = expect_api_error(ws.admin.previews_read(&PreviewReadParams {
        preview_id: manifest.preview_id.clone(),
        max_size: Some(128),
    }));
    assert_eq!(purged.code, ErrorCode::NotFound, "{purged:?}");

    ws.stop();
}

#[test]
fn thumbnail_cache_tracks_source_digest_recovers_tampering_and_clears_on_rebuild() {
    let mut ws = Workspace::start();
    let (asset_id, version_id) = ws.import_sample(SampleCode::A);
    ws.wait_derived_ready(&version_id);
    let manifest = ws
        .admin
        .previews_get(&PreviewsGetParams {
            asset_id: asset_id.clone(),
            version_id: None,
            kind: PreviewKind::ContactSheet,
            sequence: None,
            frame_key: None,
            frame_selector: None,
            background: Some(PreviewBackground::Checkerboard),
            columns: Some(4),
        })
        .expect("previews.get");
    let preview_id = manifest.preview_id.clone();
    let first = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: preview_id.clone(),
            max_size: Some(128),
        })
        .expect("thumbnail read");
    let first_bytes = decode_base64(&first.data_base64);
    let thumb_path = ws.library.join(thumb_relative_path(&preview_id, 128));
    assert!(thumb_path.is_file());

    // The thumbnail row records the digest of the full preview it came from.
    let (preview_sha, thumb_manifest_json): (String, Option<String>) = ws
        .open_db()
        .query_row(
            "SELECT p.content_sha256, t.manifest_json
             FROM derived_outputs p
             JOIN derived_outputs t ON t.cache_key = ?2
             WHERE p.cache_key = ?1 AND p.output_kind = 'preview'
               AND t.output_kind = 'preview_thumbnail'",
            params![preview_id, thumb_key(&preview_id, 128)],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("preview and thumb rows");
    let source = serde_json::from_str::<serde_json::Value>(
        thumb_manifest_json.as_deref().expect("thumb manifest_json"),
    )
    .expect("thumb manifest json")
    .get("source_preview_sha256")
    .and_then(serde_json::Value::as_str)
    .map(str::to_string);
    assert_eq!(source.as_deref(), Some(preview_sha.as_str()));

    // A tampered thumbnail file is not served or re-indexed; the variant is
    // regenerated from the complete preview cache instead.
    let full = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: preview_id.clone(),
            max_size: None,
        })
        .expect("full read");
    let full_bytes = decode_base64(&full.data_base64);
    fs::write(&thumb_path, &full_bytes).expect("tamper thumbnail file");
    let recovered = ws
        .admin
        .previews_read(&PreviewReadParams {
            preview_id: preview_id.clone(),
            max_size: Some(128),
        })
        .expect("regenerated thumbnail read");
    assert_eq!(recovered.image_sha256, first.image_sha256);
    assert_eq!(decode_base64(&recovered.data_base64), first_bytes);
    assert_eq!(fs::read(&thumb_path).expect("restored thumb"), first_bytes);

    // Index rebuild removes committed thumbnails along with the preview caches.
    let rebuilt = ws
        .admin
        .admin_maintenance_rebuild_index(
            &RebuildIndexParams {
                scope: Some(RebuildIndexScope::All),
            },
            Some("rebuild-thumbnails"),
        )
        .expect("rebuild index");
    assert!(rebuilt.removed_preview_files > 0);
    assert!(
        !thumb_path.exists(),
        "rebuild must clear thumbnail cache files"
    );
    let remaining: i64 = ws
        .open_db()
        .query_row(
            "SELECT COUNT(*) FROM derived_outputs WHERE output_kind = 'preview_thumbnail'",
            [],
            |row| row.get(0),
        )
        .expect("thumb rows after rebuild");
    assert_eq!(remaining, 0);

    ws.stop();
}
