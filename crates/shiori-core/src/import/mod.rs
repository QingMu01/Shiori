//! `assets.import.plan` / `assets.import.commit`, import drafts and the
//! `import_commit` job (contract §8.8–§8.10).
//!
//! Import only accepts controlled upload sessions or whitelisted import roots.
//! Planning validates every item and builds a draft with previews; commit turns
//! the draft into an asynchronous job. Sibling files: `params` / `draft` /
//! `preview` / `plan` (planning side), `commit` and `runner` (execution side),
//! plus the two accepted sources: `upload` (controlled upload sessions) and
//! `roots` (whitelisted import roots). This file re-exports the entry points
//! other modules call
//! (`crate::import::X`).

mod commit;
mod draft;
mod params;
mod plan;
mod preview;
pub mod roots;
mod runner;
pub mod upload;

pub(crate) use self::commit::commit;
pub use self::draft::{DRAFT_RETENTION_SECONDS, remove_draft_preview_files};
pub(crate) use self::draft::{
    basename_or_default, find_draft_item_in_plan, purge_expired_drafts_tx, validate_file_specs,
    with_file_context,
};
pub(crate) use self::params::{SourceContext, resolve_import_source_for_import};
pub(crate) use self::plan::plan;
pub use self::runner::{ImportCommitRunner, register_default_runner};
pub(crate) use self::runner::{
    conflict_source_changed_with_role, finalize_cancelled_import_job_tx,
};
