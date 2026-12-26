use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shiori_api::{Channel, FrameStructureMode, FrameStructureSpec, MetadataFields};
use shiori_core::library::Library;
use shiori_core::process::dispatch;
use shiori_core::process::shutdown::Shutdown;
use shiori_core::process::state::CoreState;
use shiori_core::samples::{self, SampleCode};
use shiori_core::test_support::{self, SeedAssetResult, SeedAssetSpec};
use tempfile::TempDir;

struct TestLibrary {
    _tmp: TempDir,
    library: PathBuf,
    runtime: PathBuf,
    seeded: SeedAssetResult,
}

impl TestLibrary {
    fn with_png() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let library = tmp.path().join("library");
        let runtime = tmp.path().join("runtime");
        let source = tmp.path().join("sample.png");
        std::fs::write(
            &source,
            samples::source_png(SampleCode::D).expect("sample png"),
        )
        .expect("write sample");
        let metadata = MetadataFields {
            title: Some(samples::SAMPLE_TITLE.to_string()),
            tags: vec!["灰白".to_string()],
            ..MetadataFields::default()
        };
        let frame_structure = FrameStructureSpec {
            mode: FrameStructureMode::Single,
            grid: None,
            empty_keys: None,
            sequences: None,
            frames: None,
        };
        let seeded = test_support::seed_imported_asset(
            &library,
            &SeedAssetSpec {
                source_path: &source,
                source_name: "sample.png",
                frame_structure: &frame_structure,
                metadata: &metadata,
            },
        )
        .expect("seed png asset");
        Self {
            _tmp: tmp,
            library,
            runtime,
            seeded,
        }
    }

    fn open_state(&self) -> Arc<CoreState> {
        let (library, database) = Library::open_or_init(&self.library).expect("open library");
        Arc::new(CoreState {
            library,
            db: database,
            runtime_dir: self.runtime.clone(),
            admin_token: "a".repeat(64),
            started_at: shiori_core::storage::time::now_rfc3339(),
            shutdown: Arc::new(Shutdown::default()),
            quota: Default::default(),
            data_listen: None,
            admin_listen: None,
        })
    }
}

struct RunningCore {
    lib: TestLibrary,
    state: Arc<CoreState>,
    handle: Option<JoinHandle<()>>,
}

impl RunningCore {
    fn start(lib: TestLibrary) -> Self {
        let state = lib.open_state();
        let handle = shiori_core::jobs::worker::spawn(state.clone()).expect("spawn worker");
        Self {
            lib,
            state,
            handle: Some(handle),
        }
    }

    fn admin_call(&self, method: &str, params: Value) -> Value {
        let line = serde_json::to_vec(&json!({
            "protocol_version": "1",
            "id": "req",
            "method": method,
            "params": params,
            "token": self.state.admin_token,
        }))
        .expect("encode request");
        let response = dispatch::handle_line(&self.state, Channel::Admin, &line).response;
        assert!(
            response.ok,
            "admin call {method} failed: {:?}",
            response.error
        );
        response.result.unwrap_or(Value::Null)
    }

    fn stop(mut self) {
        self.state.shutdown.request();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn wait_until(label: &str, timeout: Duration, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    loop {
        if check() {
            return;
        }
        assert!(Instant::now() < deadline, "timeout waiting for {label}");
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn count(state: &CoreState, sql: &str) -> i64 {
    let conn = state.db.lock();
    conn.query_row(sql, [], |row| row.get(0))
        .unwrap_or_else(|error| panic!("query failed ({sql}): {error}"))
}

#[test]
fn png_assets_stay_out_of_content_repair_and_flag_rebuilds_index() {
    let core = RunningCore::start(TestLibrary::with_png());
    let version_id = core.lib.seeded.version_id.clone();
    wait_until(
        "initial worker reconciliation",
        Duration::from_secs(15),
        || {
            let pending = count(
                &core.state,
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
            );
            let docs = count(&core.state, "SELECT COUNT(*) FROM search_documents");
            let stats = count(
                &core.state,
                "SELECT COUNT(*) FROM derived_outputs WHERE output_kind = 'version_stats'",
            );
            let previews = count(
                &core.state,
                "SELECT COUNT(*) FROM derived_outputs WHERE output_kind = 'preview'",
            );
            pending == 0 && docs == 1 && stats == 1 && previews == 1
        },
    );

    // Read paths invoke content repair; a PNG-backed version must not get a
    // content profile row or go through package parsing.
    for query in ["向上爆发", "灰白"] {
        let result = core.admin_call("assets.search", json!({ "query": query, "limit": 10 }));
        assert!(result.get("items").is_some(), "{result}");
        let facets = core.admin_call("facets.list", json!({ "fields": ["asset_class"] }));
        assert!(
            facets
                .get("fields")
                .and_then(Value::as_array)
                .is_some_and(|fields| !fields.is_empty()),
            "{facets}"
        );
    }
    {
        let conn = core.state.db.lock();
        let version_profiles: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM content_profiles WHERE version_id = ?1",
                rusqlite::params![version_id],
                |row| row.get(0),
            )
            .expect("profile count");
        let total_profiles: i64 = conn
            .query_row("SELECT COUNT(*) FROM content_profiles", [], |row| {
                row.get(0)
            })
            .expect("total profile count");
        assert_eq!(version_profiles, 0);
        assert_eq!(total_profiles, 0);
    }
    assert!(
        !shiori_core::search::reconcile_search_index(&core.state).expect("light reconcile"),
        "an idle library with a fresh index must not rebuild"
    );

    // A flagged reconcile request rebuilds immediately even when counts match.
    let generation_before = {
        let conn = core.state.db.lock();
        conn.query_row(
            "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'index_generation'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .expect("generation")
    };
    {
        let conn = core.state.db.lock();
        conn.execute(
            "UPDATE controlled_terms SET aliases_json = ?1 WHERE canonical = '灰白'",
            rusqlite::params![json!(["gray", "grey", "white", "platinum"]).to_string()],
        )
        .expect("update controlled terms");
        conn.execute("UPDATE search_documents SET aliases_json = '[]'", [])
            .expect("stale aliases");
        conn.execute(
            "INSERT INTO settings(key, value) VALUES ('search_documents_reconcile', 'true')
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [],
        )
        .expect("flag reconcile");
    }
    wait_until("flag reconcile clears", Duration::from_secs(5), || {
        let conn = core.state.db.lock();
        let flag: String = conn
            .query_row(
                "SELECT value FROM settings WHERE key = 'search_documents_reconcile'",
                [],
                |row| row.get(0),
            )
            .unwrap_or_default();
        let aliases: Option<String> = conn
            .query_row(
                "SELECT aliases_json FROM search_documents WHERE asset_id = ?1",
                rusqlite::params![core.lib.seeded.asset_id],
                |row| row.get(0),
            )
            .ok();
        flag == "false" && aliases.is_some_and(|raw| raw.contains("platinum"))
    });
    let generation_after = {
        let conn = core.state.db.lock();
        conn.query_row(
            "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'index_generation'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .expect("generation")
    };
    assert!(generation_after > generation_before);
    core.stop();
}

#[test]
fn reconcile_search_index_lightweight_skips_drift_and_flag_forces_rebuild() {
    let lib = TestLibrary::with_png();
    let state = lib.open_state();
    assert!(
        shiori_core::search::reconcile_search_index(&state).expect("initial reconcile"),
        "missing documents must trigger initial rebuild"
    );
    assert!(!shiori_core::search::reconcile_search_index(&state).expect("clean reconcile"));
    let generation_before = {
        let conn = state.db.lock();
        conn.query_row(
            "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'index_generation'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .expect("generation")
    };
    {
        let conn = state.db.lock();
        conn.execute(
            "UPDATE controlled_terms SET aliases_json = ?1 WHERE canonical = '灰白'",
            rusqlite::params![json!(["gray", "grey", "white", "platinum"]).to_string()],
        )
        .expect("update controlled terms");
        conn.execute("UPDATE search_documents SET aliases_json = '[]'", [])
            .expect("stale aliases");
    }
    // Counts still match and the flag is false, so the lightweight path does
    // not perform the expensive per-document drift comparison.
    assert!(
        !shiori_core::search::reconcile_search_index(&state).expect("lightweight reconcile"),
        "drift alone must wait for the periodic full scan or an explicit flag"
    );
    {
        let conn = state.db.lock();
        conn.execute(
            "INSERT INTO settings(key, value) VALUES ('search_documents_reconcile', 'true')
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [],
        )
        .expect("flag reconcile");
    }
    assert!(
        shiori_core::search::reconcile_search_index(&state).expect("flagged reconcile"),
        "flag must force an immediate rebuild without waiting for drift scan"
    );
    let conn = state.db.lock();
    let flag: String = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'search_documents_reconcile'",
            [],
            |row| row.get(0),
        )
        .expect("flag");
    assert_eq!(flag, "false");
    let aliases: String = conn
        .query_row(
            "SELECT aliases_json FROM search_documents WHERE asset_id = ?1",
            rusqlite::params![lib.seeded.asset_id],
            |row| row.get(0),
        )
        .expect("aliases");
    assert!(aliases.contains("platinum"), "{aliases}");
    let generation_after: i64 = conn
        .query_row(
            "SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'index_generation'",
            [],
            |row| row.get(0),
        )
        .expect("generation");
    assert!(generation_after > generation_before);
}

#[test]
fn set_based_reconcile_enqueues_missing_stats_and_preview_once() {
    let lib = TestLibrary::with_png();
    let state = lib.open_state();
    let version_id = lib.seeded.version_id.clone();
    for _ in 0..10 {
        if !shiori_core::jobs::derived::process_next(&state, &state.shutdown)
            .expect("process outbox")
        {
            break;
        }
    }
    {
        let conn = state.db.lock();
        let pending: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
                [],
                |row| row.get(0),
            )
            .expect("pending outbox");
        assert_eq!(pending, 0);
        let stats: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM derived_outputs
                 WHERE version_id = ?1 AND output_kind = 'version_stats'
                   AND manifest_json IS NOT NULL",
                rusqlite::params![version_id],
                |row| row.get(0),
            )
            .expect("stats count");
        let previews: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM derived_outputs
                 WHERE version_id = ?1 AND output_kind = 'preview'
                   AND content_sha256 != '' AND manifest_json IS NOT NULL",
                rusqlite::params![version_id],
                |row| row.get(0),
            )
            .expect("preview count");
        assert_eq!(stats, 1);
        assert_eq!(previews, 1);
        conn.execute(
            "DELETE FROM derived_outputs WHERE version_id = ?1",
            rusqlite::params![version_id],
        )
        .expect("clear outputs");
    }

    assert!(shiori_core::jobs::derived::reconcile_version_stats(&state).expect("stats reconcile"));
    {
        let conn = state.db.lock();
        let pending: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM outbox
                 WHERE acknowledged_at IS NULL AND kind = 'derived.version_stats'
                   AND json_extract(payload_json, '$.version_id') = ?1",
                rusqlite::params![version_id],
                |row| row.get(0),
            )
            .expect("pending stats");
        assert_eq!(pending, 1);
    }
    assert!(
        !shiori_core::jobs::derived::reconcile_version_stats(&state)
            .expect("stats reconcile pending"),
        "an existing pending stats entry must suppress duplicates"
    );

    assert!(shiori_core::jobs::derived::reconcile_previews(&state).expect("preview reconcile"));
    {
        let conn = state.db.lock();
        let pending: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM outbox
                 WHERE acknowledged_at IS NULL AND kind = 'derived.preview'
                   AND json_extract(payload_json, '$.version_id') = ?1",
                rusqlite::params![version_id],
                |row| row.get(0),
            )
            .expect("pending preview");
        assert_eq!(pending, 1);
    }
    assert!(
        !shiori_core::jobs::derived::reconcile_previews(&state).expect("preview reconcile pending"),
        "an existing pending preview entry must suppress duplicates"
    );

    for _ in 0..10 {
        if !shiori_core::jobs::derived::process_next(&state, &state.shutdown)
            .expect("process reconcile outbox")
        {
            break;
        }
    }
    {
        let conn = state.db.lock();
        let stats: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM derived_outputs
                 WHERE version_id = ?1 AND output_kind = 'version_stats'",
                rusqlite::params![version_id],
                |row| row.get(0),
            )
            .expect("stats restored");
        let previews: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM derived_outputs
                 WHERE version_id = ?1 AND output_kind = 'preview'",
                rusqlite::params![version_id],
                |row| row.get(0),
            )
            .expect("preview restored");
        assert_eq!(stats, 1);
        assert_eq!(previews, 1);
    }
    assert!(!shiori_core::jobs::derived::reconcile_version_stats(&state).expect("stats settled"));
    assert!(!shiori_core::jobs::derived::reconcile_previews(&state).expect("preview settled"));

    // Poisoned preview outbox rows (attempts >= 3 and already acknowledged)
    // must not be re-enqueued forever.
    {
        let conn = state.db.lock();
        conn.execute(
            "DELETE FROM derived_outputs WHERE version_id = ?1 AND output_kind = 'preview'",
            rusqlite::params![version_id],
        )
        .expect("clear preview output");
        let updated = conn
            .execute(
                "UPDATE outbox SET attempts = 3
                 WHERE kind = 'derived.preview' AND acknowledged_at IS NOT NULL
                   AND json_extract(payload_json, '$.version_id') = ?1",
                rusqlite::params![version_id],
            )
            .expect("mark preview poison");
        assert!(updated >= 1, "expected acknowledged preview outbox rows");
    }
    assert!(
        !shiori_core::jobs::derived::reconcile_previews(&state).expect("poison preview skipped"),
        "poisoned preview entries must not be retried forever"
    );
    let conn = state.db.lock();
    let pending: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM outbox
             WHERE acknowledged_at IS NULL AND kind = 'derived.preview'",
            [],
            |row| row.get(0),
        )
        .expect("pending preview after poison");
    assert_eq!(pending, 0);
}

#[test]
fn worker_requeues_missing_outputs_after_periodic_reconcile() {
    let core = RunningCore::start(TestLibrary::with_png());
    let version_id = core.lib.seeded.version_id.clone();
    wait_until("initial outputs", Duration::from_secs(15), || {
        let stats = count(
            &core.state,
            "SELECT COUNT(*) FROM derived_outputs WHERE output_kind = 'version_stats'",
        );
        let previews = count(
            &core.state,
            "SELECT COUNT(*) FROM derived_outputs WHERE output_kind = 'preview'",
        );
        stats == 1 && previews == 1
    });
    {
        let conn = core.state.db.lock();
        conn.execute(
            "DELETE FROM derived_outputs WHERE version_id = ?1",
            rusqlite::params![version_id],
        )
        .expect("clear derived outputs");
    }
    wait_until(
        "periodic derived reconcile",
        Duration::from_secs(15),
        || {
            let conn = core.state.db.lock();
            let stats: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM derived_outputs
                     WHERE version_id = ?1 AND output_kind = 'version_stats'",
                    rusqlite::params![version_id],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            let previews: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM derived_outputs
                     WHERE version_id = ?1 AND output_kind = 'preview'",
                    rusqlite::params![version_id],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            let pending: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM outbox WHERE acknowledged_at IS NULL",
                    [],
                    |row| row.get(0),
                )
                .unwrap_or(1);
            stats == 1 && previews == 1 && pending == 0
        },
    );
    core.stop();
}
