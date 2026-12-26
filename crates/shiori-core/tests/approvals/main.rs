use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;
use shiori_api::*;
use shiori_testkit::assert::expect_api_error;
use shiori_testkit::process::CoreServer;
use tempfile::TempDir;

mod policy_and_retry;
mod request_lifecycle;
mod restricted_and_bulk;
mod support;
