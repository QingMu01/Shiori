//! Phase 5.1 integration tests: format adaptation, content units/locations,
//! controlled previews, package export, schema v18 migration and backups.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::content::{MAX_CONTENT_UNITS, MAX_TABLE_COLUMNS};
use shiori_testkit::process::CoreServer;
use shiori_testkit::tools::require_tool_or_skip;
use tempfile::TempDir;

#[allow(unused_imports)]
pub use shiori_testkit::assert::expect_api_error;

mod atlas;
mod content_preview;
mod documents;
mod formats;
mod migration;
mod support;
