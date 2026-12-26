//! Controlled export (`assets.export`), delivery records and export job execution
//! (contract §8.38–§8.39).
//!
//! Export only publishes a fresh directory outside the library and runtime
//! directories: items are staged, verified and then published all-or-nothing by
//! the job runner. Stages live in sibling files: `spec` / `submit` (request side),
//! `job_items` / `staging` / `verify` / `finalize` / `job` (execution side),
//! `deliveries` (records), `manifest` (manifest construction and verification)
//! and `maintenance`. This file re-exports the entry points other modules call
//! (`crate::export::X`).

mod deliveries;
mod finalize;
mod job;
mod job_items;
mod maintenance;
pub mod manifest;
mod spec;
mod staging;
mod submit;
mod verify;

use std::time::Duration;

pub(crate) use self::deliveries::{
    deliveries_get, deliveries_list, delivery_item_identity, delivery_visibility_info,
    event_delivery_visible,
};
pub use self::job::{ExportAssetsRunner, register_default_runner};
pub(crate) use self::maintenance::cleanup_staging_for_gc;
pub(crate) use self::submit::submit;

/// Upper bound for built-in export processor execution per job.
pub(super) const EXPORT_PROCESSOR_TIMEOUT: Duration = Duration::from_secs(300);
