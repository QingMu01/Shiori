use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine as _;
use rusqlite::Connection;
use serde_json::{Value, json};
use shiori_api::*;
use shiori_core::samples::{self, SampleCode};
use tempfile::TempDir;

use shiori_testkit::assert::expect_api_error;
use shiori_testkit::process::CoreServer;

mod batch_dry_run;
mod detect;
mod frame_content;
mod lifecycle;
mod retention;
mod support;
mod trash_and_data;
mod uploads;
mod versioning;
