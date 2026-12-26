//! Phase 6.1 CLI + hub end-to-end tests against two real Core processes.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shiori_api::*;
use shiori_testkit::assert::parse_json_output as parse_json;
use shiori_testkit::cli::{CliRunner, for_shiori_bin};

mod cli_contract;
mod search_routing;
mod support;
mod transfer_plan;
mod transfer_validation;
