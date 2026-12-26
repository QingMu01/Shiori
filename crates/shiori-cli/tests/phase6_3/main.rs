//! Phase 6.3 CLI + Core API end-to-end tests: event long polling, three-way
//! metadata merge, frame-structure merge and conflict decision records.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shiori_api::*;
use shiori_testkit::assert::parse_json_output as parse_json;
use shiori_testkit::cli::{CliRunner, for_shiori_bin};

mod cli_contract;
mod events;
mod frame_merge;
mod metadata_merge;
mod support;
