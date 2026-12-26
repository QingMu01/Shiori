use super::*;

pub(crate) fn make_workspace() -> (TempDir, PathBuf, PathBuf, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let library = tmp.path().join("library");
    let runtime = tmp.path().join("runtime");
    let log = tmp.path().join("core.log");
    let samples_root = tmp.path().join("samples");
    samples::write_sample_tree(&samples_root).expect("write samples");
    (tmp, library, runtime, log, samples_root)
}

pub(crate) fn single_spec() -> FrameStructureSpec {
    FrameStructureSpec {
        mode: FrameStructureMode::Single,
        grid: None,
        empty_keys: None,
        sequences: None,
        frames: None,
    }
}

pub(crate) fn seed_sample_asset(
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

pub(crate) fn issue_params(subject: &str, tier: CapabilityTier) -> IssueSessionParams {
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

pub(crate) fn issue_session(
    admin: &mut ApiClient,
    subject: &str,
    tier: CapabilityTier,
) -> IssueSessionResult {
    admin
        .admin_session_issue(&issue_params(subject, tier))
        .expect("issue session")
}

pub(crate) fn open_db(library: &Path) -> Connection {
    Connection::open(library.join("catalog.db")).expect("open catalog")
}

pub(crate) fn count(db: &Connection, sql: &str) -> i64 {
    db.query_row(sql, [], |row| row.get(0))
        .expect("count query")
}

pub(crate) fn audit_count(db: &Connection, command: &str) -> i64 {
    db.query_row(
        "SELECT COUNT(*) FROM audit_events WHERE command = ?1",
        [command],
        |row| row.get(0),
    )
    .expect("audit count")
}

pub(crate) fn blob_path(library: &Path, sha256: &str) -> PathBuf {
    library
        .join("blobs")
        .join(&sha256[..2])
        .join(&sha256[2..4])
        .join(sha256)
}

pub(crate) fn derived_files(library: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let dir = library.join("derived");
    collect_files(&dir, &mut files);
    files
}

pub(crate) fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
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

pub(crate) fn parse_rfc3339_seconds(value: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(value)
        .expect("rfc3339")
        .timestamp()
}

pub(crate) fn chrono_delta_seconds(a: &str, b: &str) -> i64 {
    parse_rfc3339_seconds(b) - parse_rfc3339_seconds(a)
}

// ---------------------------------------------------------------------------
// Import roots and idempotency
// ---------------------------------------------------------------------------

pub(crate) fn insert_job_row(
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

pub(crate) struct TestImportRunner;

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

pub(crate) fn prepare_replay_root(parent: &Path) -> PathBuf {
    let path = parent.join(format!("replay-root-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&path).unwrap();
    path
}

pub(crate) fn downgrade_library_to_v9(library: &Path) {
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

pub(crate) fn start_core(library: &Path, runtime: &Path, log: &Path) -> (CoreServer, ApiClient) {
    start_core_env(library, runtime, log, &[])
}

pub(crate) fn start_core_env(
    library: &Path,
    runtime: &Path,
    log: &Path,
    envs: &[(&str, &str)],
) -> (CoreServer, ApiClient) {
    CoreServer::start(
        &shiori_testkit::shiori_core_bin!(),
        library,
        runtime,
        log,
        envs,
    )
}

pub(crate) fn spawn_core(
    library: &Path,
    runtime: &Path,
    log: &Path,
    envs: &[(&str, &str)],
) -> CoreServer {
    CoreServer::spawn(
        &shiori_testkit::shiori_core_bin!(),
        library,
        runtime,
        log,
        envs,
    )
}

pub(crate) fn stop_core(mut proc: CoreServer) {
    proc.stop();
}

pub(crate) fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) {
    shiori_testkit::wait::wait_for("condition", timeout, &mut predicate);
}
