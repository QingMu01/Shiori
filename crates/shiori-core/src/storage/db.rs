//! SQLite catalog access, forward-only migrations and short transaction helpers.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;
use shiori_api::{ApiError, ErrorCode};

use crate::process::error::{StartupError, StartupErrorKind};
use crate::storage::time::now_rfc3339;

/// Current library schema version supported by this build.
pub const CURRENT_SCHEMA_VERSION: u32 = 23;

struct Migration {
    version: u32,
    sql: &'static str,
    /// Table rebuilds that replace a referenced table require foreign key
    /// enforcement to be suspended around the migration transaction.
    requires_foreign_keys_off: bool,
}

const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        sql: V1_SCHEMA,
        requires_foreign_keys_off: false,
    },
    Migration {
        version: 2,
        sql: V2_SCHEMA,
        requires_foreign_keys_off: false,
    },
    Migration {
        version: 3,
        sql: V3_SCHEMA,
        requires_foreign_keys_off: false,
    },
    Migration {
        version: 4,
        sql: V4_SCHEMA,
        requires_foreign_keys_off: false,
    },
    Migration {
        version: 5,
        sql: V5_SCHEMA,
        requires_foreign_keys_off: false,
    },
    Migration {
        version: 6,
        sql: V6_SCHEMA,
        requires_foreign_keys_off: false,
    },
    Migration {
        version: 7,
        sql: V7_SCHEMA,
        requires_foreign_keys_off: false,
    },
    Migration {
        version: 8,
        sql: V8_SCHEMA,
        requires_foreign_keys_off: false,
    },
    Migration {
        version: 9,
        sql: V9_SCHEMA,
        requires_foreign_keys_off: false,
    },
    Migration {
        version: 10,
        sql: V10_SCHEMA,
        requires_foreign_keys_off: false,
    },
    Migration {
        version: 11,
        sql: V11_SCHEMA,
        requires_foreign_keys_off: false,
    },
    Migration {
        version: 12,
        sql: V12_SCHEMA,
        requires_foreign_keys_off: false,
    },
    Migration {
        version: 13,
        sql: V13_SCHEMA,
        requires_foreign_keys_off: false,
    },
    Migration {
        version: 14,
        sql: V14_SCHEMA,
        requires_foreign_keys_off: false,
    },
    Migration {
        version: 15,
        sql: V15_SCHEMA,
        requires_foreign_keys_off: false,
    },
    Migration {
        version: 16,
        sql: V16_SCHEMA,
        requires_foreign_keys_off: false,
    },
    Migration {
        version: 17,
        sql: V17_SCHEMA,
        requires_foreign_keys_off: false,
    },
    Migration {
        version: 18,
        sql: V18_SCHEMA,
        requires_foreign_keys_off: true,
    },
    Migration {
        version: 19,
        sql: V19_SCHEMA,
        requires_foreign_keys_off: false,
    },
    Migration {
        version: 20,
        sql: V20_SCHEMA,
        requires_foreign_keys_off: false,
    },
    Migration {
        version: 21,
        sql: V21_SCHEMA,
        requires_foreign_keys_off: false,
    },
    Migration {
        version: 22,
        sql: V22_SCHEMA,
        requires_foreign_keys_off: false,
    },
    Migration {
        version: 23,
        sql: V23_SCHEMA,
        requires_foreign_keys_off: false,
    },
];

const V1_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
INSERT OR IGNORE INTO settings(key, value) VALUES ('derived_paused', 'false');
INSERT OR IGNORE INTO settings(key, value) VALUES ('index_generation', '0');

CREATE TABLE IF NOT EXISTS sessions (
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
CREATE INDEX IF NOT EXISTS idx_sessions_created ON sessions(created_at DESC);

CREATE TABLE IF NOT EXISTS audit_events (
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
CREATE TRIGGER IF NOT EXISTS audit_events_no_update
BEFORE UPDATE ON audit_events
BEGIN
    SELECT RAISE(ABORT, 'audit_events is append-only');
END;
CREATE TRIGGER IF NOT EXISTS audit_events_no_delete
BEFORE DELETE ON audit_events
BEGIN
    SELECT RAISE(ABORT, 'audit_events is append-only');
END;

CREATE TABLE IF NOT EXISTS events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    event_type TEXT NOT NULL,
    at TEXT NOT NULL,
    data_json TEXT NOT NULL DEFAULT '{}'
);

CREATE TABLE IF NOT EXISTS idempotency (
    principal TEXT NOT NULL,
    method TEXT NOT NULL,
    idempotency_key TEXT NOT NULL,
    params_hash TEXT NOT NULL,
    result_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    expires_epoch INTEGER NOT NULL,
    PRIMARY KEY (principal, method, idempotency_key)
);
CREATE INDEX IF NOT EXISTS idx_idempotency_expires ON idempotency(expires_epoch);

CREATE TABLE IF NOT EXISTS outbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    acknowledged_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_outbox_pending ON outbox(acknowledged_at, id);
"#;

const V2_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS assets (
    asset_id TEXT PRIMARY KEY,
    asset_class TEXT NOT NULL CHECK (asset_class IN ('static_image', 'frame_sequence')),
    lifecycle TEXT NOT NULL DEFAULT 'active'
        CHECK (lifecycle IN ('active', 'trashed', 'purged')),
    placement_path TEXT NOT NULL DEFAULT '/',
    current_version_id TEXT,
    metadata_revision INTEGER NOT NULL DEFAULT 1 CHECK (metadata_revision >= 1),
    title TEXT,
    summary TEXT,
    description TEXT,
    category TEXT,
    series TEXT,
    applicable_scenes_json TEXT NOT NULL DEFAULT '[]',
    avoid_scenes_json TEXT NOT NULL DEFAULT '[]',
    notes TEXT,
    tags_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    trashed_at TEXT,
    purge_after TEXT,
    purge_after_epoch INTEGER,
    created_by_json TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX IF NOT EXISTS idx_assets_lifecycle ON assets(lifecycle, purge_after_epoch);
CREATE INDEX IF NOT EXISTS idx_assets_current_version ON assets(current_version_id);

CREATE TABLE IF NOT EXISTS asset_versions (
    version_id TEXT PRIMARY KEY,
    asset_id TEXT NOT NULL REFERENCES assets(asset_id) ON DELETE CASCADE,
    version_number INTEGER NOT NULL CHECK (version_number >= 1),
    origin TEXT NOT NULL
        CHECK (origin IN ('import', 'replace_content', 'restore', 'structure_update')),
    created_at TEXT NOT NULL,
    created_by_json TEXT NOT NULL,
    technical_facts_json TEXT NOT NULL,
    frame_map_json TEXT NOT NULL,
    sequences_json TEXT NOT NULL,
    default_sequence TEXT,
    frame_structure_summary_json TEXT NOT NULL,
    UNIQUE (asset_id, version_number)
);
CREATE INDEX IF NOT EXISTS idx_versions_asset ON asset_versions(asset_id, version_number);

CREATE TABLE IF NOT EXISTS version_file_refs (
    version_id TEXT NOT NULL REFERENCES asset_versions(version_id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    ordinal INTEGER NOT NULL DEFAULT 0,
    name TEXT NOT NULL,
    mime TEXT NOT NULL,
    blob_sha256 TEXT NOT NULL,
    size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
    PRIMARY KEY (version_id, role)
);
CREATE INDEX IF NOT EXISTS idx_file_refs_blob ON version_file_refs(blob_sha256);

CREATE TABLE IF NOT EXISTS blobs (
    sha256 TEXT PRIMARY KEY,
    size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
    created_at TEXT NOT NULL,
    verified_at TEXT
);

CREATE TABLE IF NOT EXISTS metadata_field_sources (
    asset_id TEXT NOT NULL REFERENCES assets(asset_id) ON DELETE CASCADE,
    field TEXT NOT NULL,
    source_json TEXT NOT NULL,
    PRIMARY KEY (asset_id, field)
);

CREATE TABLE IF NOT EXISTS metadata_history (
    asset_id TEXT NOT NULL REFERENCES assets(asset_id) ON DELETE CASCADE,
    revision INTEGER NOT NULL CHECK (revision >= 1),
    at TEXT NOT NULL,
    source_json TEXT NOT NULL,
    changes_json TEXT NOT NULL,
    PRIMARY KEY (asset_id, revision)
);

CREATE TABLE IF NOT EXISTS jobs (
    job_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    status TEXT NOT NULL
        CHECK (status IN ('queued', 'running', 'succeeded', 'partial', 'failed', 'cancelled')),
    owner_kind TEXT NOT NULL CHECK (owner_kind IN ('admin', 'session')),
    owner_session_id TEXT,
    library_visible INTEGER NOT NULL DEFAULT 0,
    progress_completed INTEGER NOT NULL DEFAULT 0,
    progress_total INTEGER NOT NULL DEFAULT 0,
    result_json TEXT,
    error_json TEXT,
    attempts INTEGER NOT NULL DEFAULT 0,
    payload_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    started_at TEXT,
    finished_at TEXT,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_jobs_status ON jobs(status, created_at);

CREATE TABLE IF NOT EXISTS job_items (
    job_id TEXT NOT NULL REFERENCES jobs(job_id) ON DELETE CASCADE,
    item_index INTEGER NOT NULL,
    payload_json TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'succeeded', 'failed')),
    result_json TEXT,
    asset_id TEXT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (job_id, item_index)
);

CREATE TABLE IF NOT EXISTS import_roots (
    root_id TEXT PRIMARY KEY,
    path TEXT NOT NULL UNIQUE,
    label TEXT,
    added_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_import_roots_added ON import_roots(added_at, root_id);

CREATE TABLE IF NOT EXISTS derived_outputs (
    cache_key TEXT PRIMARY KEY,
    output_kind TEXT NOT NULL,
    asset_id TEXT,
    version_id TEXT,
    processor_id TEXT NOT NULL,
    processor_version TEXT NOT NULL,
    relative_path TEXT NOT NULL,
    content_sha256 TEXT NOT NULL,
    generated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_derived_version ON derived_outputs(version_id);
CREATE INDEX IF NOT EXISTS idx_derived_asset ON derived_outputs(asset_id);

INSERT OR IGNORE INTO settings(key, value) VALUES ('derived_paused', 'false');
INSERT OR IGNORE INTO settings(key, value) VALUES ('index_generation', '0');
"#;

const V3_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS import_drafts (
    draft_id TEXT PRIMARY KEY,
    owner_kind TEXT NOT NULL CHECK (owner_kind IN ('admin', 'session')),
    owner_session_id TEXT,
    principal_kind TEXT NOT NULL CHECK (principal_kind IN ('ai', 'human')),
    principal_id TEXT NOT NULL,
    adapter TEXT,
    root_id TEXT NOT NULL,
    plan_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    expires_epoch INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open', 'committed')),
    committed_job_id TEXT,
    committed_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_import_drafts_expires ON import_drafts(expires_epoch);

CREATE TABLE IF NOT EXISTS draft_previews (
    preview_id TEXT PRIMARY KEY,
    draft_id TEXT NOT NULL REFERENCES import_drafts(draft_id) ON DELETE CASCADE,
    item_index INTEGER NOT NULL,
    manifest_json TEXT NOT NULL,
    relative_path TEXT NOT NULL,
    content_sha256 TEXT NOT NULL,
    generated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_draft_previews_draft ON draft_previews(draft_id);

ALTER TABLE derived_outputs ADD COLUMN manifest_json TEXT;
"#;

const V4_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS controlled_terms (
    canonical TEXT PRIMARY KEY,
    aliases_json TEXT NOT NULL
);
INSERT OR IGNORE INTO controlled_terms(canonical, aliases_json) VALUES
    ('向上爆发', '["upward_burst","upward burst"]'),
    ('灰白', '["gray","grey","gray-white","grey-white"]'),
    ('爆发', '["burst"]');

CREATE TABLE IF NOT EXISTS search_documents (
    asset_id TEXT PRIMARY KEY REFERENCES assets(asset_id) ON DELETE CASCADE,
    version_id TEXT NOT NULL,
    metadata_revision INTEGER NOT NULL,
    filename TEXT NOT NULL,
    title TEXT NOT NULL,
    summary TEXT NOT NULL,
    description TEXT NOT NULL,
    tags_json TEXT NOT NULL,
    aliases_json TEXT NOT NULL,
    indexed_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_search_documents_version ON search_documents(version_id);
"#;

const V5_SCHEMA: &str = r#"
ALTER TABLE version_file_refs ADD COLUMN technical_facts_json TEXT;
"#;

const V6_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS analysis_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    timezone TEXT NOT NULL DEFAULT 'UTC',
    daily_budget_cents INTEGER NOT NULL DEFAULT 0 CHECK (daily_budget_cents >= 0),
    max_concurrency INTEGER NOT NULL DEFAULT 1 CHECK (max_concurrency >= 1),
    updated_at TEXT NOT NULL
);
INSERT OR IGNORE INTO analysis_settings(id, timezone, daily_budget_cents, max_concurrency, updated_at)
VALUES (1, 'UTC', 0, 1, '2026-12-17T00:00:00Z');

CREATE TABLE IF NOT EXISTS analysis_providers (
    provider_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('http_json')),
    endpoint TEXT NOT NULL,
    model TEXT NOT NULL,
    version TEXT NOT NULL,
    capabilities_json TEXT NOT NULL,
    cost_cents_per_call INTEGER NOT NULL CHECK (cost_cents_per_call >= 0),
    api_key_env TEXT,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS analysis_policies (
    task_kind TEXT PRIMARY KEY
        CHECK (task_kind IN ('semantic_analysis', 'text_embedding', 'visual_embedding')),
    enabled INTEGER NOT NULL,
    trigger TEXT NOT NULL CHECK (trigger IN ('auto', 'manual', 'scheduled')),
    windows_json TEXT,
    provider_id TEXT,
    outbound_authorized INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL
);
INSERT OR IGNORE INTO analysis_policies(
    task_kind, enabled, trigger, windows_json, provider_id, outbound_authorized, updated_at
) VALUES
    ('semantic_analysis', 1, 'manual', NULL, NULL, 0, '2026-12-17T00:00:00Z'),
    ('text_embedding', 0, 'auto', NULL, NULL, 0, '2026-12-17T00:00:00Z'),
    ('visual_embedding', 0, 'auto', NULL, NULL, 0, '2026-12-17T00:00:00Z');

CREATE TABLE IF NOT EXISTS analysis_units (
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
CREATE INDEX IF NOT EXISTS idx_analysis_units_status ON analysis_units(status, wait_reason);
CREATE INDEX IF NOT EXISTS idx_analysis_units_asset ON analysis_units(asset_id, version_id);
CREATE INDEX IF NOT EXISTS idx_analysis_units_job ON analysis_units(job_id);
CREATE INDEX IF NOT EXISTS idx_analysis_units_target ON analysis_units(task_kind, asset_id, version_id, frame_key, unit_id);

CREATE TABLE IF NOT EXISTS analysis_results (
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
CREATE INDEX IF NOT EXISTS idx_analysis_results_version ON analysis_results(asset_id, version_id);
CREATE INDEX IF NOT EXISTS idx_analysis_results_digest ON analysis_results(asset_id, version_id, input_digest);

CREATE TABLE IF NOT EXISTS analysis_vectors (
    task_kind TEXT NOT NULL CHECK (task_kind IN ('text_embedding', 'visual_embedding')),
    asset_id TEXT NOT NULL,
    version_id TEXT NOT NULL,
    frame_key TEXT NOT NULL DEFAULT '',
    input_digest TEXT NOT NULL,
    provider_id TEXT NOT NULL,
    model TEXT NOT NULL,
    model_version TEXT NOT NULL,
    dimensions INTEGER NOT NULL CHECK (dimensions > 0),
    vector_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (
        task_kind, asset_id, version_id, frame_key,
        input_digest, provider_id, model, model_version
    )
);
CREATE INDEX IF NOT EXISTS idx_analysis_vectors_version ON analysis_vectors(asset_id, version_id);
CREATE INDEX IF NOT EXISTS idx_analysis_vectors_digest ON analysis_vectors(asset_id, version_id, task_kind, input_digest);

CREATE TABLE IF NOT EXISTS analysis_usage (
    entry_id INTEGER PRIMARY KEY AUTOINCREMENT,
    day TEXT NOT NULL,
    job_id TEXT,
    unit_id INTEGER,
    task_kind TEXT NOT NULL,
    asset_id TEXT,
    version_id TEXT,
    frame_key TEXT,
    provider_id TEXT NOT NULL,
    model TEXT NOT NULL,
    model_version TEXT NOT NULL,
    input_digest TEXT NOT NULL,
    cost_cents INTEGER NOT NULL CHECK (cost_cents >= 0),
    status TEXT NOT NULL CHECK (status IN ('reserved', 'succeeded', 'failed', 'unknown', 'cancelled')),
    created_at TEXT NOT NULL,
    settled_at TEXT,
    failure_reason TEXT
);
CREATE INDEX IF NOT EXISTS idx_analysis_usage_day ON analysis_usage(day, status);
CREATE INDEX IF NOT EXISTS idx_analysis_usage_unit ON analysis_usage(unit_id);

CREATE TABLE IF NOT EXISTS analysis_outbound_log (
    log_id INTEGER PRIMARY KEY AUTOINCREMENT,
    at TEXT NOT NULL,
    job_id TEXT,
    unit_id INTEGER,
    task_kind TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    version_id TEXT NOT NULL,
    frame_key TEXT NOT NULL DEFAULT '',
    provider_id TEXT NOT NULL,
    model TEXT NOT NULL,
    model_version TEXT NOT NULL,
    input_digest TEXT NOT NULL,
    endpoint TEXT NOT NULL,
    http_status INTEGER,
    outcome TEXT NOT NULL,
    error_reason TEXT,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    request_bytes INTEGER NOT NULL DEFAULT 0,
    response_bytes INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_analysis_outbound_log_at ON analysis_outbound_log(at);

ALTER TABLE job_items ADD COLUMN unit_id INTEGER;
CREATE INDEX IF NOT EXISTS idx_job_items_unit ON job_items(unit_id);
"#;

const V7_SCHEMA: &str = r#"
CREATE TABLE version_file_refs_v7 (
    version_id TEXT NOT NULL REFERENCES asset_versions(version_id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    ordinal INTEGER NOT NULL DEFAULT 0 CHECK (ordinal >= 0),
    position INTEGER NOT NULL DEFAULT 0 CHECK (position >= 0),
    name TEXT NOT NULL,
    mime TEXT NOT NULL,
    blob_sha256 TEXT NOT NULL,
    size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
    technical_facts_json TEXT,
    PRIMARY KEY (version_id, role, ordinal)
);
INSERT INTO version_file_refs_v7(
    version_id, role, ordinal, position, name, mime, blob_sha256, size_bytes,
    technical_facts_json
)
SELECT version_id, role, 0, ordinal, name, mime, blob_sha256, size_bytes,
       technical_facts_json
FROM version_file_refs;
DROP TABLE version_file_refs;
ALTER TABLE version_file_refs_v7 RENAME TO version_file_refs;
CREATE INDEX IF NOT EXISTS idx_file_refs_blob ON version_file_refs(blob_sha256);
CREATE INDEX IF NOT EXISTS idx_file_refs_version ON version_file_refs(version_id, position);
"#;

const V8_SCHEMA: &str = r#"
UPDATE job_items
SET unit_id = (
    SELECT MIN(u2.unit_id)
    FROM analysis_units u1
    JOIN analysis_units u2
      ON u2.task_kind = u1.task_kind
     AND u2.asset_id = u1.asset_id
     AND u2.version_id = u1.version_id
     AND u2.frame_key = u1.frame_key
     AND u2.input_digest = u1.input_digest
     AND COALESCE(u2.provider_id, '') = COALESCE(u1.provider_id, '')
     AND COALESCE(u2.model, '') = COALESCE(u1.model, '')
     AND COALESCE(u2.model_version, '') = COALESCE(u1.model_version, '')
     AND u2.status IN ('queued', 'running')
    WHERE u1.unit_id = job_items.unit_id
      AND u1.status IN ('queued', 'running')
);
DELETE FROM analysis_units
WHERE status IN ('queued', 'running')
  AND unit_id > (
    SELECT MIN(u2.unit_id)
    FROM analysis_units u2
    WHERE u2.task_kind = analysis_units.task_kind
      AND u2.asset_id = analysis_units.asset_id
      AND u2.version_id = analysis_units.version_id
      AND u2.frame_key = analysis_units.frame_key
      AND u2.input_digest = analysis_units.input_digest
      AND COALESCE(u2.provider_id, '') = COALESCE(analysis_units.provider_id, '')
      AND COALESCE(u2.model, '') = COALESCE(analysis_units.model, '')
      AND COALESCE(u2.model_version, '') = COALESCE(analysis_units.model_version, '')
      AND u2.status IN ('queued', 'running')
  );
UPDATE job_items
SET unit_id = (
    SELECT MIN(u2.unit_id)
    FROM analysis_units u1
    JOIN analysis_units u2
      ON u2.task_kind = u1.task_kind
     AND u2.asset_id = u1.asset_id
     AND u2.version_id = u1.version_id
     AND u2.frame_key = u1.frame_key
     AND u2.status = 'queued'
    WHERE u1.unit_id = job_items.unit_id
      AND u1.status = 'queued'
);
DELETE FROM analysis_units
WHERE status = 'queued'
  AND unit_id > (
    SELECT MIN(u2.unit_id)
    FROM analysis_units u2
    WHERE u2.task_kind = analysis_units.task_kind
      AND u2.asset_id = analysis_units.asset_id
      AND u2.version_id = analysis_units.version_id
      AND u2.frame_key = analysis_units.frame_key
      AND u2.status = 'queued'
  );
CREATE UNIQUE INDEX IF NOT EXISTS idx_analysis_units_active_target
    ON analysis_units(
        task_kind, asset_id, version_id, frame_key, input_digest,
        COALESCE(provider_id, ''), COALESCE(model, ''), COALESCE(model_version, '')
    )
    WHERE status IN ('queued', 'running');
CREATE UNIQUE INDEX IF NOT EXISTS idx_analysis_units_queued_scope
    ON analysis_units(task_kind, asset_id, version_id, frame_key)
    WHERE status = 'queued';
"#;

const V9_SCHEMA: &str = r#"
ALTER TABLE search_documents ADD COLUMN semantic_json TEXT NOT NULL DEFAULT '{}';
INSERT OR REPLACE INTO settings(key, value) VALUES ('search_documents_reconcile', 'true');
INSERT OR REPLACE INTO controlled_terms(canonical, aliases_json) VALUES
    ('向上爆发', '["upward_burst","upward burst","upward-burst"]'),
    ('灰白', '["gray","grey","gray-white","grey-white","gray white","grey white","white"]'),
    ('爆发', '["burst","explosion"]'),
    ('特效', '["effect","effects","vfx","fx"]'),
    ('透明', '["transparent","transparency"]'),
    ('单次', '["once","single play","play once","non-looping","no loop"]'),
    ('循环', '["loop","looping"]'),
    ('向上', '["upward","up","rising"]'),
    ('向下', '["downward","down","falling"]'),
    ('向左', '["leftward","left"]'),
    ('向右', '["rightward","right"]'),
    ('角色脚下', '["underfoot","at character feet","character feet","feet"]'),
    ('受击', '["hit","impact","damage"]'),
    ('反馈', '["feedback"]'),
    ('起始', '["start","initial","begin"]'),
    ('峰值', '["peak","max"]'),
    ('消散', '["fade","dissipate","disappear"]'),
    ('能量', '["energy"]');
"#;

const V10_SCHEMA: &str = r#"
CREATE TABLE analysis_policies_v10 (
    task_kind TEXT PRIMARY KEY
        CHECK (task_kind IN ('semantic_analysis', 'text_embedding', 'visual_embedding', 'ocr')),
    enabled INTEGER NOT NULL,
    trigger TEXT NOT NULL CHECK (trigger IN ('auto', 'manual', 'scheduled')),
    windows_json TEXT,
    provider_id TEXT,
    outbound_authorized INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL
);
INSERT INTO analysis_policies_v10(
    task_kind, enabled, trigger, windows_json, provider_id, outbound_authorized, updated_at
)
SELECT task_kind, enabled, trigger, windows_json, provider_id, outbound_authorized, updated_at
FROM analysis_policies;
INSERT OR IGNORE INTO analysis_policies_v10(
    task_kind, enabled, trigger, windows_json, provider_id, outbound_authorized, updated_at
) VALUES ('ocr', 0, 'manual', NULL, NULL, 0, '2026-12-18T00:00:00Z');
DROP TABLE analysis_policies;
ALTER TABLE analysis_policies_v10 RENAME TO analysis_policies;

CREATE TABLE analysis_units_v10 (
    unit_id INTEGER PRIMARY KEY AUTOINCREMENT,
    task_kind TEXT NOT NULL
        CHECK (task_kind IN ('semantic_analysis', 'text_embedding', 'visual_embedding', 'ocr')),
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
INSERT INTO analysis_units_v10(
    unit_id, task_kind, asset_id, version_id, frame_key, input_digest,
    trigger, status, wait_reason, attempts, error_json,
    provider_id, model, model_version, job_id,
    created_at, updated_at, started_at, finished_at
)
SELECT unit_id, task_kind, asset_id, version_id, frame_key, input_digest,
       trigger, status, wait_reason, attempts, error_json,
       provider_id, model, model_version, job_id,
       created_at, updated_at, started_at, finished_at
FROM analysis_units;
DROP TABLE analysis_units;
ALTER TABLE analysis_units_v10 RENAME TO analysis_units;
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

CREATE TABLE analysis_results_v10 (
    task_kind TEXT NOT NULL CHECK (task_kind IN ('semantic_analysis', 'ocr')),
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
INSERT INTO analysis_results_v10(
    task_kind, asset_id, version_id, frame_key, input_digest,
    provider_id, model, model_version, result_json, created_at
)
SELECT task_kind, asset_id, version_id, frame_key, input_digest,
       provider_id, model, model_version, result_json, created_at
FROM analysis_results;
DROP TABLE analysis_results;
ALTER TABLE analysis_results_v10 RENAME TO analysis_results;
CREATE INDEX idx_analysis_results_version ON analysis_results(asset_id, version_id);
CREATE INDEX idx_analysis_results_digest ON analysis_results(asset_id, version_id, input_digest);

ALTER TABLE search_documents ADD COLUMN ocr_json TEXT NOT NULL DEFAULT '[]';
INSERT OR REPLACE INTO settings(key, value) VALUES ('search_documents_reconcile', 'true');
"#;

const V11_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS collections (
    collection_id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    description TEXT,
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    created_by_json TEXT NOT NULL DEFAULT '{}'
);
CREATE TABLE IF NOT EXISTS collection_members (
    collection_id TEXT NOT NULL REFERENCES collections(collection_id) ON DELETE CASCADE,
    asset_id TEXT NOT NULL,
    added_at TEXT NOT NULL,
    added_by_json TEXT NOT NULL DEFAULT '{}',
    PRIMARY KEY (collection_id, asset_id)
);
CREATE INDEX IF NOT EXISTS idx_collection_members_asset ON collection_members(asset_id, collection_id);
CREATE TABLE IF NOT EXISTS field_policies (
    field TEXT PRIMARY KEY,
    mode TEXT NOT NULL CHECK (mode IN ('open', 'restricted')),
    allowed_kinds_json TEXT NOT NULL DEFAULT '[]',
    updated_at TEXT NOT NULL
);
INSERT OR IGNORE INTO field_policies(field, mode, allowed_kinds_json, updated_at) VALUES
    ('title', 'open', '[]', '2026-12-19T00:00:00Z'),
    ('summary', 'open', '[]', '2026-12-19T00:00:00Z'),
    ('description', 'open', '[]', '2026-12-19T00:00:00Z'),
    ('category', 'open', '[]', '2026-12-19T00:00:00Z'),
    ('series', 'open', '[]', '2026-12-19T00:00:00Z'),
    ('applicable_scenes', 'open', '[]', '2026-12-19T00:00:00Z'),
    ('avoid_scenes', 'open', '[]', '2026-12-19T00:00:00Z'),
    ('notes', 'open', '[]', '2026-12-19T00:00:00Z'),
    ('tags', 'open', '[]', '2026-12-19T00:00:00Z'),
    ('relations', 'open', '[]', '2026-12-19T00:00:00Z');
CREATE TABLE IF NOT EXISTS asset_relations (
    asset_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('variant_of','alternative_to','references','derived_from')),
    target_asset_id TEXT NOT NULL,
    source_json TEXT NOT NULL,
    PRIMARY KEY (asset_id, kind, target_asset_id)
);
CREATE INDEX IF NOT EXISTS idx_asset_relations_target ON asset_relations(target_asset_id, kind);
CREATE TABLE IF NOT EXISTS tag_promotions (
    promotion_id INTEGER PRIMARY KEY AUTOINCREMENT,
    batch_key TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    version_id TEXT NOT NULL,
    from_revision INTEGER NOT NULL,
    to_revision INTEGER NOT NULL,
    tags_json TEXT NOT NULL,
    source_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    reverted_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_tag_promotions_batch ON tag_promotions(batch_key, reverted_at);
CREATE INDEX IF NOT EXISTS idx_tag_promotions_asset ON tag_promotions(asset_id, reverted_at);
INSERT OR REPLACE INTO settings(key, value) VALUES ('tag_promotion_policy', '{"enabled":false,"min_confidence":0.8,"updated_at":"2026-12-19T00:00:00Z"}');
"#;

const V12_SCHEMA: &str = r#"
ALTER TABLE assets ADD COLUMN trashed_at_epoch INTEGER;
UPDATE assets
SET trashed_at_epoch = CAST(strftime('%s', trashed_at) AS INTEGER)
WHERE trashed_at IS NOT NULL AND trashed_at_epoch IS NULL;

CREATE TABLE IF NOT EXISTS upload_sessions (
    upload_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    target_placement TEXT NOT NULL DEFAULT '/',
    status TEXT NOT NULL CHECK (status IN ('open', 'sealed', 'consumed', 'cancelled')),
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    expires_epoch INTEGER NOT NULL,
    sealed_at TEXT,
    consumed_at TEXT,
    consumed_job_id TEXT,
    cancelled_at TEXT,
    created_by_json TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX IF NOT EXISTS idx_upload_sessions_created ON upload_sessions(created_at DESC);
CREATE INDEX IF NOT EXISTS idx_upload_sessions_session ON upload_sessions(session_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_upload_sessions_status ON upload_sessions(status);

CREATE TABLE IF NOT EXISTS upload_files (
    upload_id TEXT NOT NULL REFERENCES upload_sessions(upload_id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
    sha256 TEXT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (upload_id, path)
);

ALTER TABLE import_drafts ADD COLUMN source_kind TEXT NOT NULL DEFAULT 'root';
ALTER TABLE import_drafts ADD COLUMN upload_id TEXT;
INSERT OR IGNORE INTO settings(key, value) VALUES ('trash_retention_seconds', '604800');
"#;

const V13_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS tag_promotion_tags (
    promotion_id INTEGER NOT NULL,
    asset_id TEXT NOT NULL,
    tag TEXT NOT NULL,
    batch_key TEXT NOT NULL,
    version_id TEXT NOT NULL,
    added_at TEXT NOT NULL,
    taken_over_at TEXT,
    reverted_at TEXT,
    PRIMARY KEY (promotion_id, tag)
);
CREATE INDEX IF NOT EXISTS idx_tag_promotion_tags_asset
    ON tag_promotion_tags(asset_id, batch_key, reverted_at, taken_over_at);
CREATE INDEX IF NOT EXISTS idx_tag_promotion_tags_version
    ON tag_promotion_tags(asset_id, version_id);

INSERT OR IGNORE INTO tag_promotion_tags(
    promotion_id, asset_id, tag, batch_key, version_id, added_at, taken_over_at, reverted_at
)
SELECT p.promotion_id, p.asset_id, json_each.value, p.batch_key, p.version_id,
       p.created_at,
       CASE
         WHEN p.reverted_at IS NOT NULL THEN NULL
         WHEN NOT EXISTS (
           SELECT 1 FROM metadata_field_sources s
           WHERE s.asset_id = p.asset_id AND s.field = 'tags'
             AND json_extract(s.source_json, '$.policy') = 'tag_promotion'
         ) THEN COALESCE(
           (SELECT json_extract(s.source_json, '$.written_at')
            FROM metadata_field_sources s
            WHERE s.asset_id = p.asset_id AND s.field = 'tags'),
           p.created_at
         )
         ELSE NULL
       END,
       p.reverted_at
FROM tag_promotions p, json_each(p.tags_json)
WHERE json_each.type = 'text';
"#;

const V14_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS output_roots (
    root_id TEXT PRIMARY KEY,
    path TEXT NOT NULL UNIQUE,
    label TEXT,
    added_at TEXT NOT NULL,
    created_by_json TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX IF NOT EXISTS idx_output_roots_added ON output_roots(added_at ASC, root_id ASC);

CREATE TABLE IF NOT EXISTS session_output_roots (
    session_id TEXT NOT NULL,
    root_id TEXT NOT NULL REFERENCES output_roots(root_id) ON DELETE CASCADE,
    granted_at TEXT NOT NULL,
    granted_by_json TEXT NOT NULL DEFAULT '{}',
    PRIMARY KEY (session_id, root_id)
);
CREATE INDEX IF NOT EXISTS idx_session_output_roots_session
    ON session_output_roots(session_id, root_id);
CREATE INDEX IF NOT EXISTS idx_session_output_roots_root
    ON session_output_roots(root_id);

CREATE TABLE IF NOT EXISTS export_deliveries (
    delivery_id TEXT PRIMARY KEY,
    job_id TEXT NOT NULL UNIQUE,
    owner_kind TEXT NOT NULL CHECK (owner_kind IN ('admin', 'session')),
    owner_session_id TEXT,
    library_visible INTEGER NOT NULL DEFAULT 0,
    root_id TEXT NOT NULL,
    target_relative_path TEXT NOT NULL,
    target_path TEXT NOT NULL,
    status TEXT NOT NULL
        CHECK (status IN ('queued', 'running', 'delivered', 'failed')),
    manifest_schema TEXT,
    manifest_sha256 TEXT,
    manifest_size_bytes INTEGER,
    manifest_json TEXT,
    processor_id TEXT NOT NULL,
    processor_version TEXT NOT NULL,
    item_count INTEGER NOT NULL DEFAULT 0 CHECK (item_count >= 0),
    output_count INTEGER NOT NULL DEFAULT 0 CHECK (output_count >= 0),
    total_bytes INTEGER NOT NULL DEFAULT 0 CHECK (total_bytes >= 0),
    created_at TEXT NOT NULL,
    started_at TEXT,
    delivered_at TEXT,
    failed_at TEXT,
    error_json TEXT,
    UNIQUE (root_id, target_relative_path)
);
CREATE INDEX IF NOT EXISTS idx_export_deliveries_created
    ON export_deliveries(created_at DESC, delivery_id ASC);
CREATE INDEX IF NOT EXISTS idx_export_deliveries_owner
    ON export_deliveries(owner_kind, owner_session_id);
CREATE INDEX IF NOT EXISTS idx_export_deliveries_job
    ON export_deliveries(job_id);

CREATE TABLE IF NOT EXISTS export_delivery_items (
    delivery_id TEXT NOT NULL
        REFERENCES export_deliveries(delivery_id) ON DELETE CASCADE,
    item_index INTEGER NOT NULL CHECK (item_index >= 0),
    asset_id TEXT NOT NULL,
    version_id TEXT NOT NULL,
    bind_current INTEGER NOT NULL DEFAULT 0,
    selection_json TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL DEFAULT 'queued'
        CHECK (status IN ('queued', 'running', 'succeeded', 'failed')),
    output_count INTEGER NOT NULL DEFAULT 0 CHECK (output_count >= 0),
    output_bytes INTEGER NOT NULL DEFAULT 0 CHECK (output_bytes >= 0),
    error_json TEXT,
    PRIMARY KEY (delivery_id, item_index)
);

CREATE TABLE IF NOT EXISTS asset_derivations (
    child_asset_id TEXT PRIMARY KEY
        REFERENCES assets(asset_id) ON DELETE CASCADE,
    source_asset_id TEXT NOT NULL,
    source_version_id TEXT NOT NULL,
    selection_json TEXT NOT NULL,
    processor_id TEXT NOT NULL,
    processor_version TEXT NOT NULL,
    params_json TEXT NOT NULL,
    source_delivery_id TEXT,
    source_delivery_item_index INTEGER,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_asset_derivations_source
    ON asset_derivations(source_asset_id, source_version_id);

CREATE TABLE IF NOT EXISTS approvals (
    approval_id TEXT PRIMARY KEY,
    action TEXT NOT NULL,
    requester_kind TEXT NOT NULL
        CHECK (requester_kind IN ('ai', 'human', 'admin')),
    requester_session_id TEXT,
    requester_principal_id TEXT NOT NULL,
    target_session_id TEXT,
    params_json TEXT NOT NULL,
    payload_digest TEXT NOT NULL,
    preview_digest TEXT NOT NULL,
    status TEXT NOT NULL
        CHECK (status IN ('pending', 'approved', 'denied', 'expired', 'revoked', 'consumed')),
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    expires_epoch INTEGER NOT NULL,
    decided_at TEXT,
    decided_by_json TEXT,
    decision_reason TEXT,
    executed_at TEXT,
    execution_result_json TEXT,
    execution_error_json TEXT,
    revoked_at TEXT,
    revoked_reason TEXT
);
CREATE INDEX IF NOT EXISTS idx_approvals_status
    ON approvals(status, expires_epoch);
CREATE INDEX IF NOT EXISTS idx_approvals_requester
    ON approvals(requester_kind, requester_session_id, requester_principal_id, action);
CREATE INDEX IF NOT EXISTS idx_approvals_created
    ON approvals(created_at DESC, approval_id ASC);

INSERT OR IGNORE INTO settings(key, value) VALUES (
    'approval_policy',
    '{"bulk_delete_threshold":10,"approval_ttl_seconds":3600,"restricted_field_approval":true,"max_pending_per_session":20}'
);
"#;

const V15_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS candidate_sets (
    candidate_set_id TEXT PRIMARY KEY,
    owner_kind TEXT NOT NULL CHECK (owner_kind IN ('session', 'admin')),
    owner_session_id TEXT,
    owner_principal_kind TEXT NOT NULL CHECK (owner_principal_kind IN ('ai', 'human')),
    owner_principal_id TEXT NOT NULL,
    name TEXT,
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    capacity INTEGER NOT NULL CHECK (capacity >= 1 AND capacity <= 200),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    expires_epoch INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_candidate_sets_owner
    ON candidate_sets(owner_session_id, expires_epoch);
CREATE INDEX IF NOT EXISTS idx_candidate_sets_expires
    ON candidate_sets(expires_epoch);

CREATE TABLE IF NOT EXISTS candidate_items (
    candidate_set_id TEXT NOT NULL
        REFERENCES candidate_sets(candidate_set_id) ON DELETE CASCADE,
    item_index INTEGER NOT NULL CHECK (item_index >= 0),
    item_id TEXT NOT NULL UNIQUE,
    asset_id TEXT NOT NULL,
    version_id TEXT NOT NULL,
    sequence_name TEXT,
    frame_key TEXT,
    metadata_revision INTEGER NOT NULL CHECK (metadata_revision >= 1),
    added_at TEXT NOT NULL,
    PRIMARY KEY (candidate_set_id, item_index)
);
CREATE INDEX IF NOT EXISTS idx_candidate_items_asset
    ON candidate_items(asset_id);

CREATE TABLE IF NOT EXISTS job_history (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    job_id TEXT NOT NULL,
    at TEXT NOT NULL,
    kind TEXT NOT NULL,
    detail_json TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX IF NOT EXISTS idx_job_history_job
    ON job_history(job_id, seq);

ALTER TABLE jobs ADD COLUMN cancel_requested_at TEXT;
ALTER TABLE jobs ADD COLUMN cancel_reason TEXT;
"#;

const V16_SCHEMA: &str = r#"
ALTER TABLE analysis_providers ADD COLUMN deployment TEXT NOT NULL DEFAULT 'external'
    CHECK (deployment IN ('external', 'local', 'hybrid'));
ALTER TABLE analysis_providers ADD COLUMN local_capabilities_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE analysis_providers ADD COLUMN shared_image_text_space INTEGER NOT NULL DEFAULT 0;

ALTER TABLE analysis_units ADD COLUMN provider_pinned INTEGER NOT NULL DEFAULT 0;
ALTER TABLE analysis_outbound_log ADD COLUMN external INTEGER NOT NULL DEFAULT 1;
ALTER TABLE analysis_usage ADD COLUMN external INTEGER NOT NULL DEFAULT 1;

DROP INDEX IF EXISTS idx_analysis_units_active_target;
DROP INDEX IF EXISTS idx_analysis_units_queued_scope;
CREATE UNIQUE INDEX idx_analysis_units_active_target
    ON analysis_units(
        task_kind, asset_id, version_id, frame_key, input_digest,
        COALESCE(provider_id, ''), COALESCE(model, ''), COALESCE(model_version, ''),
        provider_pinned
    )
    WHERE status IN ('queued', 'running');
CREATE UNIQUE INDEX idx_analysis_units_queued_scope
    ON analysis_units(
        task_kind, asset_id, version_id, frame_key,
        COALESCE(provider_id, ''), COALESCE(model, ''), COALESCE(model_version, ''),
        provider_pinned
    )
    WHERE status = 'queued';

CREATE TABLE IF NOT EXISTS analysis_index_heads (
    task_kind TEXT PRIMARY KEY
        CHECK (task_kind IN ('semantic_analysis', 'text_embedding', 'visual_embedding', 'ocr')),
    provider_id TEXT NOT NULL,
    model TEXT NOT NULL,
    model_version TEXT NOT NULL,
    generation INTEGER NOT NULL CHECK (generation > 0),
    space_id TEXT NOT NULL,
    switch_job_id TEXT,
    activated_at TEXT NOT NULL,
    prev_provider_id TEXT,
    prev_model TEXT,
    prev_model_version TEXT,
    prev_generation INTEGER,
    prev_space_id TEXT,
    prev_activated_at TEXT
);
"#;

const V17_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS asset_rights (
    asset_id TEXT PRIMARY KEY REFERENCES assets(asset_id) ON DELETE CASCADE,
    source_credential_known INTEGER NOT NULL DEFAULT 0 CHECK (source_credential_known IN (0, 1)),
    source_credential TEXT,
    license_scope_known INTEGER NOT NULL DEFAULT 0 CHECK (license_scope_known IN (0, 1)),
    license_scope TEXT,
    valid_from_known INTEGER NOT NULL DEFAULT 0 CHECK (valid_from_known IN (0, 1)),
    valid_from TEXT,
    valid_from_epoch INTEGER,
    valid_until_known INTEGER NOT NULL DEFAULT 0 CHECK (valid_until_known IN (0, 1)),
    valid_until TEXT,
    valid_until_epoch INTEGER,
    responsible_party_known INTEGER NOT NULL DEFAULT 0 CHECK (responsible_party_known IN (0, 1)),
    responsible_party TEXT,
    review_status_known INTEGER NOT NULL DEFAULT 0 CHECK (review_status_known IN (0, 1)),
    review_status TEXT NOT NULL DEFAULT 'unknown'
        CHECK (review_status IN ('unknown', 'unreviewed', 'accepted', 'rejected')),
    note_known INTEGER NOT NULL DEFAULT 0 CHECK (note_known IN (0, 1)),
    note TEXT,
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    updated_at TEXT NOT NULL,
    updated_by_json TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX IF NOT EXISTS idx_asset_rights_review_reported
    ON asset_rights(review_status, review_status_known);

CREATE TABLE IF NOT EXISTS asset_rights_history (
    asset_id TEXT NOT NULL REFERENCES assets(asset_id) ON DELETE CASCADE,
    revision INTEGER NOT NULL CHECK (revision >= 1),
    at TEXT NOT NULL,
    source_json TEXT NOT NULL,
    changes_json TEXT NOT NULL,
    batch_id TEXT,
    PRIMARY KEY (asset_id, revision)
);

CREATE TABLE IF NOT EXISTS access_rules (
    rule_id TEXT PRIMARY KEY,
    principal_kind TEXT NOT NULL CHECK (principal_kind IN ('ai', 'human')),
    principal_id TEXT NOT NULL,
    effect TEXT NOT NULL CHECK (effect IN ('allow', 'deny')),
    resource_scope TEXT NOT NULL CHECK (resource_scope IN ('all', 'asset_ids', 'placement_prefix')),
    resource_json TEXT NOT NULL DEFAULT '{}',
    field_scope TEXT NOT NULL CHECK (field_scope IN ('all', 'names')),
    fields_json TEXT NOT NULL DEFAULT '[]',
    collection_scope TEXT NOT NULL CHECK (collection_scope IN ('all', 'ids')),
    collection_ids_json TEXT NOT NULL DEFAULT '[]',
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by_json TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX IF NOT EXISTS idx_access_rules_principal
    ON access_rules(principal_kind, principal_id, rule_id);

INSERT OR IGNORE INTO settings(key, value) VALUES ('access_generation', '0');

INSERT INTO asset_rights(
    asset_id, revision, updated_at, updated_by_json
)
SELECT
    asset_id, 1, '2026-12-23T00:00:00Z',
    '{"kind":"system","principal_id":"schema_v17_seed"}'
FROM assets;

INSERT INTO asset_rights_history(
    asset_id, revision, at, source_json, changes_json, batch_id
)
SELECT
    asset_id, 1, '2026-12-23T00:00:00Z',
    '{"kind":"system","principal_id":"schema_v17_seed","written_at":"2026-12-23T00:00:00Z","policy":"schema_v17_seed"}',
    '[]', NULL
FROM assets;
"#;

const V18_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS asset_classes (
    class_id TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    support_status TEXT NOT NULL DEFAULT 'supported'
        CHECK (support_status IN ('supported', 'reserved')),
    frame_based INTEGER NOT NULL DEFAULT 0 CHECK (frame_based IN (0, 1)),
    description TEXT,
    introduced_schema INTEGER NOT NULL DEFAULT 18
);

INSERT OR IGNORE INTO asset_classes(class_id, label, support_status, frame_based, description, introduced_schema)
VALUES
    ('static_image', 'Static image', 'supported', 1, 'Single static raster image with one whole-image frame.', 18),
    ('frame_sequence', 'Frame sequence', 'supported', 1, 'Animated sequence described by a FrameMap and sequences.', 18),
    ('document', 'Document', 'supported', 0, 'Textual or structured document with locatable content units.', 18),
    ('timed_media', 'Timed media', 'reserved', 0, 'Reserved for video and audio assets (phase 5.2).', 18),
    ('model', 'Model', 'reserved', 0, 'Reserved for 3D, Spine and Live2D model packages (phase 5.3).', 18),
    ('bundle', 'Bundle', 'supported', 0, 'Multi-file archive package whose entries are listed as content units.', 18),
    ('opaque', 'Opaque', 'supported', 0, 'Unsupported or unknown file format kept readable and exportable.', 18);

CREATE TABLE assets_v18 (
    asset_id TEXT PRIMARY KEY,
    asset_class TEXT NOT NULL REFERENCES asset_classes(class_id),
    lifecycle TEXT NOT NULL DEFAULT 'active'
        CHECK (lifecycle IN ('active', 'trashed', 'purged')),
    placement_path TEXT NOT NULL DEFAULT '/',
    current_version_id TEXT,
    metadata_revision INTEGER NOT NULL DEFAULT 1 CHECK (metadata_revision >= 1),
    title TEXT,
    summary TEXT,
    description TEXT,
    category TEXT,
    series TEXT,
    applicable_scenes_json TEXT NOT NULL DEFAULT '[]',
    avoid_scenes_json TEXT NOT NULL DEFAULT '[]',
    notes TEXT,
    tags_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    trashed_at TEXT,
    purge_after TEXT,
    purge_after_epoch INTEGER,
    created_by_json TEXT NOT NULL DEFAULT '{}',
    trashed_at_epoch INTEGER
);
INSERT INTO assets_v18(
    asset_id, asset_class, lifecycle, placement_path, current_version_id,
    metadata_revision, title, summary, description, category, series,
    applicable_scenes_json, avoid_scenes_json, notes, tags_json, created_at,
    updated_at, trashed_at, purge_after, purge_after_epoch, created_by_json,
    trashed_at_epoch
)
SELECT
    asset_id, asset_class, lifecycle, placement_path, current_version_id,
    metadata_revision, title, summary, description, category, series,
    applicable_scenes_json, avoid_scenes_json, notes, tags_json, created_at,
    updated_at, trashed_at, purge_after, purge_after_epoch, created_by_json,
    trashed_at_epoch
FROM assets;
DROP TABLE assets;
ALTER TABLE assets_v18 RENAME TO assets;
CREATE INDEX IF NOT EXISTS idx_assets_lifecycle ON assets(lifecycle, purge_after_epoch);
CREATE INDEX IF NOT EXISTS idx_assets_current_version ON assets(current_version_id);

ALTER TABLE version_file_refs ADD COLUMN relative_path TEXT;

CREATE TABLE IF NOT EXISTS content_profiles (
    version_id TEXT PRIMARY KEY REFERENCES asset_versions(version_id) ON DELETE CASCADE,
    asset_id TEXT REFERENCES assets(asset_id) ON DELETE CASCADE,
    format_id TEXT NOT NULL,
    format_version TEXT,
    subtype TEXT,
    parser_id TEXT NOT NULL,
    parser_version TEXT NOT NULL,
    parse_state TEXT NOT NULL
        CHECK (parse_state IN ('parsed', 'partial', 'unsupported', 'tool_missing', 'failed')),
    preview_state TEXT NOT NULL
        CHECK (preview_state IN ('ready', 'partial', 'unsupported', 'tool_missing', 'failed')),
    statistics_json TEXT NOT NULL DEFAULT '{}',
    warnings_json TEXT NOT NULL DEFAULT '[]',
    dependencies_json TEXT NOT NULL DEFAULT '[]',
    tools_json TEXT NOT NULL DEFAULT '[]',
    limitations_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_content_profiles_asset
    ON content_profiles(asset_id, version_id);
CREATE INDEX IF NOT EXISTS idx_content_profiles_format
    ON content_profiles(format_id, subtype);

CREATE TABLE IF NOT EXISTS content_units (
    unit_id TEXT PRIMARY KEY,
    version_id TEXT NOT NULL REFERENCES asset_versions(version_id) ON DELETE CASCADE,
    asset_id TEXT REFERENCES assets(asset_id) ON DELETE CASCADE,
    file_role TEXT NOT NULL,
    ordinal INTEGER NOT NULL DEFAULT 0 CHECK (ordinal >= 0),
    relative_path TEXT,
    unit_kind TEXT NOT NULL,
    locator_json TEXT NOT NULL DEFAULT '{}',
    text TEXT,
    text_sha256 TEXT,
    order_index INTEGER NOT NULL CHECK (order_index >= 0),
    metadata_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_content_units_version_order
    ON content_units(version_id, order_index, unit_id);
CREATE INDEX IF NOT EXISTS idx_content_units_asset
    ON content_units(asset_id, version_id);
CREATE INDEX IF NOT EXISTS idx_content_units_kind
    ON content_units(version_id, unit_kind);

ALTER TABLE search_documents ADD COLUMN content_json TEXT NOT NULL DEFAULT '[]';
INSERT OR REPLACE INTO settings(key, value) VALUES ('search_documents_reconcile', 'true');
"#;

const V19_SCHEMA: &str = r#"
UPDATE asset_classes
SET support_status = 'supported',
    description = 'Video and audio timed media with probed tracks, frame sampling and timed preview/export.'
WHERE class_id = 'timed_media';

CREATE TABLE IF NOT EXISTS timed_tracks (
    version_id TEXT NOT NULL REFERENCES asset_versions(version_id) ON DELETE CASCADE,
    track_id TEXT NOT NULL,
    stream_index INTEGER NOT NULL CHECK (stream_index >= 0),
    kind TEXT NOT NULL CHECK (kind IN ('video', 'audio', 'subtitle', 'data')),
    codec TEXT NOT NULL,
    codec_tag TEXT,
    time_base_num INTEGER NOT NULL CHECK (time_base_num > 0),
    time_base_den INTEGER NOT NULL CHECK (time_base_den > 0),
    start_pts INTEGER NOT NULL DEFAULT 0,
    duration_pts INTEGER,
    duration_ms INTEGER,
    frame_rate_num INTEGER,
    frame_rate_den INTEGER,
    width INTEGER,
    height INTEGER,
    sar_num INTEGER,
    sar_den INTEGER,
    rotation INTEGER,
    display_width INTEGER,
    display_height INTEGER,
    language TEXT,
    metadata_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    PRIMARY KEY (version_id, track_id),
    UNIQUE (version_id, stream_index)
);
CREATE INDEX IF NOT EXISTS idx_timed_tracks_version_kind
    ON timed_tracks(version_id, kind, stream_index);

CREATE TABLE IF NOT EXISTS media_frames (
    version_id TEXT NOT NULL,
    track_id TEXT NOT NULL,
    frame_key TEXT NOT NULL,
    decode_index INTEGER NOT NULL CHECK (decode_index >= 0),
    source_pts_ticks INTEGER NOT NULL,
    duration_ticks INTEGER,
    keyframe INTEGER NOT NULL DEFAULT 0 CHECK (keyframe IN (0, 1)),
    sample_roles_json TEXT NOT NULL DEFAULT '[]',
    width INTEGER,
    height INTEGER,
    display_width INTEGER,
    display_height INTEGER,
    rotation INTEGER,
    sar_num INTEGER,
    sar_den INTEGER,
    pixel_sha256 TEXT,
    png_cache_key TEXT,
    created_at TEXT NOT NULL,
    PRIMARY KEY (version_id, track_id, frame_key),
    UNIQUE (version_id, track_id, decode_index),
    FOREIGN KEY (version_id, track_id)
        REFERENCES timed_tracks(version_id, track_id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_media_frames_version_track_pts
    ON media_frames(version_id, track_id, source_pts_ticks);

CREATE TABLE IF NOT EXISTS media_checkpoints (
    checkpoint_key TEXT PRIMARY KEY,
    version_id TEXT NOT NULL REFERENCES asset_versions(version_id) ON DELETE CASCADE,
    track_id TEXT,
    stage TEXT NOT NULL,
    range_start_ms INTEGER,
    range_end_ms INTEGER,
    status TEXT NOT NULL CHECK (status IN ('partial', 'done', 'failed')),
    cursor_json TEXT NOT NULL DEFAULT '{}',
    output_digest TEXT,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_media_checkpoints_version_stage
    ON media_checkpoints(version_id, track_id, stage);

ALTER TABLE content_units ADD COLUMN track_id TEXT;
ALTER TABLE content_units ADD COLUMN start_ms INTEGER;
ALTER TABLE content_units ADD COLUMN end_ms INTEGER;
CREATE INDEX IF NOT EXISTS idx_content_units_timed
    ON content_units(version_id, track_id, start_ms, end_ms);
"#;

const V20_SCHEMA: &str = r#"
CREATE TABLE __v20_sequences (
    name TEXT PRIMARY KEY,
    seq INTEGER NOT NULL
);
INSERT OR IGNORE INTO __v20_sequences(name, seq)
SELECT name, seq FROM sqlite_sequence WHERE name = 'analysis_units';

CREATE TABLE analysis_policies_v20 (
    task_kind TEXT PRIMARY KEY
        CHECK (task_kind IN ('semantic_analysis', 'text_embedding', 'visual_embedding', 'ocr', 'transcription')),
    enabled INTEGER NOT NULL,
    trigger TEXT NOT NULL CHECK (trigger IN ('auto', 'manual', 'scheduled')),
    windows_json TEXT,
    provider_id TEXT,
    outbound_authorized INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL
);
INSERT INTO analysis_policies_v20(
    task_kind, enabled, trigger, windows_json, provider_id, outbound_authorized, updated_at
)
SELECT task_kind, enabled, trigger, windows_json, provider_id, outbound_authorized, updated_at
FROM analysis_policies;
INSERT OR IGNORE INTO analysis_policies_v20(
    task_kind, enabled, trigger, windows_json, provider_id, outbound_authorized, updated_at
) VALUES ('transcription', 0, 'manual', NULL, NULL, 0, '2026-12-24T00:00:00Z');
DROP TABLE analysis_policies;
ALTER TABLE analysis_policies_v20 RENAME TO analysis_policies;

CREATE TABLE analysis_units_v20 (
    unit_id INTEGER PRIMARY KEY AUTOINCREMENT,
    task_kind TEXT NOT NULL
        CHECK (task_kind IN ('semantic_analysis', 'text_embedding', 'visual_embedding', 'ocr', 'transcription')),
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
    finished_at TEXT,
    provider_pinned INTEGER NOT NULL DEFAULT 0
);
INSERT INTO analysis_units_v20(
    unit_id, task_kind, asset_id, version_id, frame_key, input_digest,
    trigger, status, wait_reason, attempts, error_json,
    provider_id, model, model_version, job_id,
    created_at, updated_at, started_at, finished_at, provider_pinned
)
SELECT unit_id, task_kind, asset_id, version_id, frame_key, input_digest,
       trigger, status, wait_reason, attempts, error_json,
       provider_id, model, model_version, job_id,
       created_at, updated_at, started_at, finished_at, provider_pinned
FROM analysis_units;
DROP TABLE analysis_units;
ALTER TABLE analysis_units_v20 RENAME TO analysis_units;
DELETE FROM sqlite_sequence WHERE name = 'analysis_units';
INSERT INTO sqlite_sequence(name, seq)
SELECT 'analysis_units', MAX(
    COALESCE((SELECT seq FROM __v20_sequences WHERE name = 'analysis_units'), 0),
    COALESCE((SELECT MAX(unit_id) FROM analysis_units), 0)
)
WHERE MAX(
    COALESCE((SELECT seq FROM __v20_sequences WHERE name = 'analysis_units'), 0),
    COALESCE((SELECT MAX(unit_id) FROM analysis_units), 0)
) > 0;
DROP TABLE __v20_sequences;
CREATE INDEX idx_analysis_units_status ON analysis_units(status, wait_reason);
CREATE INDEX idx_analysis_units_asset ON analysis_units(asset_id, version_id);
CREATE INDEX idx_analysis_units_job ON analysis_units(job_id);
CREATE INDEX idx_analysis_units_target ON analysis_units(task_kind, asset_id, version_id, frame_key, unit_id);
CREATE UNIQUE INDEX idx_analysis_units_active_target
    ON analysis_units(
        task_kind, asset_id, version_id, frame_key, input_digest,
        COALESCE(provider_id, ''), COALESCE(model, ''), COALESCE(model_version, ''),
        provider_pinned
    )
    WHERE status IN ('queued', 'running');
CREATE UNIQUE INDEX idx_analysis_units_queued_scope
    ON analysis_units(
        task_kind, asset_id, version_id, frame_key,
        COALESCE(provider_id, ''), COALESCE(model, ''), COALESCE(model_version, ''),
        provider_pinned
    )
    WHERE status = 'queued';

CREATE TABLE analysis_results_v20 (
    task_kind TEXT NOT NULL CHECK (task_kind IN ('semantic_analysis', 'ocr', 'transcription')),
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
INSERT INTO analysis_results_v20(
    task_kind, asset_id, version_id, frame_key, input_digest,
    provider_id, model, model_version, result_json, created_at
)
SELECT task_kind, asset_id, version_id, frame_key, input_digest,
       provider_id, model, model_version, result_json, created_at
FROM analysis_results;
DROP TABLE analysis_results;
ALTER TABLE analysis_results_v20 RENAME TO analysis_results;
CREATE INDEX idx_analysis_results_version ON analysis_results(asset_id, version_id);
CREATE INDEX idx_analysis_results_digest ON analysis_results(asset_id, version_id, input_digest);

CREATE TABLE analysis_index_heads_v20 (
    task_kind TEXT PRIMARY KEY
        CHECK (task_kind IN ('semantic_analysis', 'text_embedding', 'visual_embedding', 'ocr', 'transcription')),
    provider_id TEXT NOT NULL,
    model TEXT NOT NULL,
    model_version TEXT NOT NULL,
    generation INTEGER NOT NULL CHECK (generation > 0),
    space_id TEXT NOT NULL,
    switch_job_id TEXT,
    activated_at TEXT NOT NULL,
    prev_provider_id TEXT,
    prev_model TEXT,
    prev_model_version TEXT,
    prev_generation INTEGER,
    prev_space_id TEXT,
    prev_activated_at TEXT
);
INSERT INTO analysis_index_heads_v20(
    task_kind, provider_id, model, model_version, generation, space_id,
    switch_job_id, activated_at, prev_provider_id, prev_model,
    prev_model_version, prev_generation, prev_space_id, prev_activated_at
)
SELECT task_kind, provider_id, model, model_version, generation, space_id,
       switch_job_id, activated_at, prev_provider_id, prev_model,
       prev_model_version, prev_generation, prev_space_id, prev_activated_at
FROM analysis_index_heads;
DROP TABLE analysis_index_heads;
ALTER TABLE analysis_index_heads_v20 RENAME TO analysis_index_heads;

CREATE TABLE IF NOT EXISTS media_index_state (
    version_id TEXT PRIMARY KEY REFERENCES asset_versions(version_id) ON DELETE CASCADE,
    asset_id TEXT REFERENCES assets(asset_id) ON DELETE CASCADE,
    source_digest TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending', 'partial', 'done', 'failed')),
    statistics_json TEXT NOT NULL DEFAULT '{}',
    warnings_json TEXT NOT NULL DEFAULT '[]',
    tools_json TEXT NOT NULL DEFAULT '[]',
    job_id TEXT,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_media_index_state_asset
    ON media_index_state(asset_id, version_id);

INSERT OR REPLACE INTO settings(key, value) VALUES ('search_documents_reconcile', 'true');
"#;

const V21_SCHEMA: &str = r#"
UPDATE asset_classes
SET support_status = 'supported',
    description = '3D models, Spine skeletons and Live2D model packages with structural parsing and built-in preview rendering.'
WHERE class_id = 'model';
"#;

const V22_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS transfer_receipts (
    transfer_id TEXT NOT NULL,
    direction TEXT NOT NULL CHECK (direction IN ('export', 'import')),
    peer_library_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    source_version_id TEXT,
    metadata_revision INTEGER CHECK (metadata_revision IS NULL OR metadata_revision >= 1),
    package_digest TEXT,
    state TEXT NOT NULL CHECK (state IN ('exported', 'imported', 'finalized')),
    detail_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (transfer_id, direction)
);
CREATE INDEX IF NOT EXISTS idx_transfer_receipts_asset
    ON transfer_receipts(asset_id, direction);
"#;

const V23_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS conflict_decisions (
    decision_id TEXT PRIMARY KEY,
    asset_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('metadata', 'frame_structure')),
    base_ref TEXT NOT NULL,
    expected_ref TEXT NOT NULL,
    result_ref TEXT,
    choices_json TEXT NOT NULL DEFAULT '[]',
    actor_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    detail_json TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX IF NOT EXISTS idx_conflict_decisions_asset_kind
    ON conflict_decisions(asset_id, kind, created_at DESC, decision_id DESC);
CREATE INDEX IF NOT EXISTS idx_conflict_decisions_created
    ON conflict_decisions(created_at DESC, decision_id DESC);
INSERT OR IGNORE INTO settings(key, value) VALUES ('event_stream_epoch', '0');
"#;

/// Test-only helper that builds a catalog using the production migration SQL
/// up to `target_version`. It never changes normal migration behavior and is
/// omitted from release builds.
#[cfg(debug_assertions)]
pub fn apply_migrations_up_to(
    conn: &mut Connection,
    target_version: u32,
) -> Result<u32, StartupError> {
    let map_err = |context: &'static str, error: rusqlite::Error| {
        StartupError::with_source(
            StartupErrorKind::Runtime,
            context,
            std::io::Error::other(error.to_string()),
        )
    };
    if target_version == 0 || target_version > CURRENT_SCHEMA_VERSION {
        return Err(StartupError::new(
            StartupErrorKind::InvalidArguments,
            format!(
                "historical schema version {target_version} is outside 1..={CURRENT_SCHEMA_VERSION}"
            ),
        ));
    }
    let needs_fk_off = MIGRATIONS.iter().any(|migration| {
        migration.version <= target_version && migration.requires_foreign_keys_off
    });
    if needs_fk_off {
        conn.pragma_update(None, "foreign_keys", "OFF")
            .map_err(|error| map_err("failed to suspend foreign keys", error))?;
    }
    let result = (|| -> Result<(), StartupError> {
        let tx = conn
            .transaction()
            .map_err(|error| map_err("failed to begin historical migration transaction", error))?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                version INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );",
        )
        .map_err(|error| map_err("failed to create schema_migrations", error))?;
        for migration in MIGRATIONS {
            if migration.version > target_version {
                break;
            }
            tx.execute_batch(migration.sql)
                .map_err(|error| map_err("failed to apply historical migration", error))?;
            tx.execute(
                "INSERT INTO schema_migrations(version, applied_at) VALUES (?1, ?2)",
                (migration.version, now_rfc3339()),
            )
            .map_err(|error| map_err("failed to record historical migration", error))?;
        }
        tx.commit()
            .map_err(|error| map_err("failed to commit historical migration", error))
    })();
    if needs_fk_off {
        let _ = conn.pragma_update(None, "foreign_keys", "ON");
    }
    result?;
    Ok(target_version)
}

pub struct Database {
    conn: Mutex<Connection>,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self, StartupError> {
        let conn = Connection::open(path).map_err(|error| {
            StartupError::with_source(
                StartupErrorKind::Runtime,
                format!("failed to open catalog database {}", path.display()),
                std::io::Error::other(error.to_string()),
            )
        })?;
        configure(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn configure(conn: &Connection) -> Result<(), StartupError> {
    let map = |error: rusqlite::Error| {
        StartupError::with_source(
            StartupErrorKind::Runtime,
            "failed to configure catalog database",
            std::io::Error::other(error.to_string()),
        )
    };
    conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))
        .map_err(map)?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(map)?;
    conn.busy_timeout(Duration::from_secs(5)).map_err(map)?;
    conn.pragma_update(None, "synchronous", "NORMAL")
        .map_err(map)?;
    Ok(())
}

/// Applies pending forward migrations and returns the schema version in the database.
pub fn migrate(conn: &mut Connection) -> Result<u32, StartupError> {
    let map_err = |context: &'static str, error: rusqlite::Error| {
        StartupError::with_source(
            StartupErrorKind::Runtime,
            context,
            std::io::Error::other(error.to_string()),
        )
    };
    let schema_table_exists: bool = conn
        .query_row(
            "SELECT COUNT(*) > 0 FROM sqlite_master
             WHERE type = 'table' AND name = 'schema_migrations'",
            [],
            |row| row.get::<_, i64>(0).map(|value| value > 0),
        )
        .map_err(|error| map_err("failed to inspect schema_migrations", error))?;
    let pre_current = if schema_table_exists {
        applied_schema_version(conn)?
    } else {
        0
    };
    if pre_current > CURRENT_SCHEMA_VERSION {
        return Err(StartupError::new(
            StartupErrorKind::IncompatibleLibrary,
            format!(
                "library schema version {pre_current} is newer than supported version {CURRENT_SCHEMA_VERSION}; upgrade Shiori Core"
            ),
        ));
    }
    let needs_fk_off = MIGRATIONS
        .iter()
        .any(|migration| migration.version > pre_current && migration.requires_foreign_keys_off);
    // Rebuilding a table referenced by foreign keys requires enforcement to be
    // suspended outside the transaction; `foreign_key_check` below validates
    // every reference before the migration commits.
    if needs_fk_off {
        conn.pragma_update(None, "foreign_keys", "OFF")
            .map_err(|error| map_err("failed to suspend foreign keys", error))?;
    }
    let result = migrate_inner(conn, pre_current, needs_fk_off);
    if needs_fk_off {
        let _ = conn.pragma_update(None, "foreign_keys", "ON");
    }
    result
}

fn migrate_inner(
    conn: &mut Connection,
    pre_current: u32,
    check_foreign_keys: bool,
) -> Result<u32, StartupError> {
    let map_err = |context: &'static str, error: rusqlite::Error| {
        StartupError::with_source(
            StartupErrorKind::Runtime,
            context,
            std::io::Error::other(error.to_string()),
        )
    };
    // All pending migrations share one transaction so a failure in a later
    // step cannot leave the catalog half-migrated relative to library.json.
    let tx = conn
        .transaction()
        .map_err(|error| map_err("failed to begin migration transaction", error))?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY,
            applied_at TEXT NOT NULL
        );",
    )
    .map_err(|error| map_err("failed to create schema_migrations", error))?;

    let applied: Option<i64> = tx
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .map_err(|error| map_err("failed to read schema version", error))?;
    let mut current = applied.unwrap_or(0).max(0) as u32;
    if current != pre_current {
        return Err(StartupError::new(
            StartupErrorKind::Runtime,
            "library schema changed while migration transaction was starting",
        ));
    }
    if current > CURRENT_SCHEMA_VERSION {
        return Err(StartupError::new(
            StartupErrorKind::IncompatibleLibrary,
            format!(
                "library schema version {current} is newer than supported version {CURRENT_SCHEMA_VERSION}; upgrade Shiori Core"
            ),
        ));
    }

    let mut pending = false;
    for migration in MIGRATIONS {
        if migration.version <= current {
            continue;
        }
        if migration.version != current + 1 {
            return Err(StartupError::new(
                StartupErrorKind::IncompatibleLibrary,
                format!(
                    "cannot migrate library schema from version {current} to {}",
                    migration.version
                ),
            ));
        }
        tx.execute_batch(migration.sql)
            .map_err(|error| map_err("failed to apply library migration", error))?;
        tx.execute(
            "INSERT INTO schema_migrations(version, applied_at) VALUES (?1, ?2)",
            (migration.version, now_rfc3339()),
        )
        .map_err(|error| map_err("failed to record library migration", error))?;
        current = migration.version;
        pending = true;
    }
    if pending && check_foreign_keys {
        let violations: rusqlite::Result<Vec<()>> = tx
            .prepare("PRAGMA foreign_key_check")
            .and_then(|mut statement| {
                statement
                    .query_map([], |_row| Ok(()))
                    .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            });
        match violations {
            Ok(rows) if rows.is_empty() => {}
            Ok(rows) => {
                return Err(StartupError::new(
                    StartupErrorKind::Runtime,
                    format!("migration produced {} foreign key violations", rows.len()),
                ));
            }
            Err(error) => return Err(map_err("failed to verify migrated foreign keys", error)),
        }
        let integrity: rusqlite::Result<Vec<String>> = tx
            .prepare("PRAGMA integrity_check")
            .and_then(|mut statement| {
                statement
                    .query_map([], |row| row.get::<_, String>(0))
                    .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
            });
        match integrity {
            Ok(rows) if rows.len() == 1 && rows[0] == "ok" => {}
            Ok(rows) => {
                return Err(StartupError::new(
                    StartupErrorKind::Runtime,
                    format!("migration integrity check failed: {}", rows.join("; ")),
                ));
            }
            Err(error) => return Err(map_err("failed to verify migrated integrity", error)),
        }
    }
    if pending {
        tx.commit()
            .map_err(|error| map_err("failed to commit library migration", error))?;
    } else {
        // Drop the transaction without committing; nothing changed.
        drop(tx);
    }
    Ok(current)
}

pub fn applied_schema_version(conn: &Connection) -> Result<u32, StartupError> {
    let version: Option<i64> = conn
        .query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
            row.get(0)
        })
        .optional()
        .map_err(|error| {
            StartupError::with_source(
                StartupErrorKind::Runtime,
                "failed to inspect schema_migrations",
                std::io::Error::other(error.to_string()),
            )
        })?;
    Ok(version.unwrap_or(0).max(0) as u32)
}

/// Converts an unexpected storage error into a stable API `internal` error
/// without leaking database details to the caller.
pub fn internal_error(context: &str, error: impl std::fmt::Display) -> ApiError {
    crate::process::log::error(
        "storage_error",
        &[
            ("context", Value::String(context.to_string())),
            ("detail", Value::String(error.to_string())),
        ],
    );
    ApiError::new(ErrorCode::Internal, "internal error")
}

pub fn map_db<T>(context: &str, result: rusqlite::Result<T>) -> Result<T, ApiError> {
    result.map_err(|error| internal_error(context, error))
}
