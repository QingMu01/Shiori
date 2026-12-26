//! Phase 4.3 integration tests: rights facts and independent read access.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::samples::{self, SampleCode};
use shiori_testkit::process::CoreServer;
use tempfile::TempDir;

#[allow(unused_imports)]
pub use shiori_testkit::assert::expect_api_error;

mod access_events;
mod access_reads;
mod access_rules;
mod access_writes;
mod rights;
mod support;
